//! AccessKit `ScrollView` + synthetic `ScrollBar` element host and scroll math.

use gpui::{
    App, Bounds, Element, ElementId, EntityId, GlobalElementId,
    InspectorElementId, Pixels, Point, SharedString, Size, Stateful,
    StatefulInteractiveElement, Window, accesskit, point, px,
};
use gpui_kit::base::{ScrollbarAxis, ScrollbarHandle};

/// Logical pixel step used for small/line accessibility scroll increments.
pub const A11Y_SCROLL_ITEM_PX: f32 = 72.0;

/// Fraction of the viewport scrolled per page-step accessibility increment.
pub const A11Y_SCROLL_PAGE_RATIO: f32 = 0.85;

pub(super) const MIN_SCROLL_OVERFLOW_PX: f32 = 0.5;
pub(super) const TRACK_WIDTH_PX: f32 = 10.0;

/// Converts a GPUI scroll offset (`0.0` down/right to `-max_px`) and extent
/// into non-negative AccessKit physical pixel `(min, current, max)` values.
#[must_use]
pub fn gpui_offset_to_accesskit(
    offset_px: f32,
    max_px: f32,
    scale_factor: f32,
) -> (f64, f64, f64) {
    let scale = f64::from(scale_factor.max(0.1));
    let safe_max = f64::from(max_px.max(0.0)) * scale;
    let clamped = f64::from((-offset_px).max(0.0)) * scale;
    (0.0, clamped.clamp(0.0, safe_max), safe_max)
}

/// Converts a target AccessKit physical scroll position back into a clamped
/// non-positive GPUI logical pixel offset (`0.0` ..= `-max_px`).
#[must_use]
pub fn accesskit_offset_to_gpui(
    target_phys: f64,
    max_px: f32,
    scale_factor: f32,
) -> f32 {
    if !target_phys.is_finite() || max_px <= 0.0 {
        return 0.0;
    }
    let scale = f64::from(scale_factor.max(0.1));
    let logical = (target_phys / scale) as f32;
    -logical.clamp(0.0, max_px.max(0.0))
}

/// Converts a GPUI negative offset (`0.0` ..= `-max_px`) into `0.0..=100.0` %.
#[must_use]
pub fn gpui_offset_to_percent(offset_px: f32, max_px: f32) -> f64 {
    if max_px <= 0.0 {
        return 0.0;
    }
    ((f64::from(-offset_px) / f64::from(max_px)) * 100.0).clamp(0.0, 100.0)
}

/// Converts a `0.0..=100.0` percentage into a clamped non-positive GPUI offset.
#[must_use]
pub fn percent_to_gpui_offset(pct: f64, max_px: f32) -> f32 {
    if !pct.is_finite() || max_px <= 0.0 {
        return 0.0;
    }
    let ratio = (pct.clamp(0.0, 100.0) / 100.0) as f32;
    -(max_px * ratio).clamp(0.0, max_px)
}

/// Computes the next clamped GPUI scroll offset for an AccessKit scroll action.
#[must_use]
pub fn step_scroll_offset(
    current: Point<f32>,
    max_offset: Size<f32>,
    viewport: Size<f32>,
    action: accesskit::Action,
    unit: Option<accesskit::ScrollUnit>,
) -> Point<f32> {
    let step_for = |vp_extent: f32| match unit {
        Some(accesskit::ScrollUnit::Page) => {
            (vp_extent * A11Y_SCROLL_PAGE_RATIO).max(A11Y_SCROLL_ITEM_PX)
        }
        Some(accesskit::ScrollUnit::Item) | None => A11Y_SCROLL_ITEM_PX,
    };

    let mut next_x = current.x.clamp(-max_offset.width.max(0.0), 0.0);
    let mut next_y = current.y.clamp(-max_offset.height.max(0.0), 0.0);
    match action {
        accesskit::Action::ScrollUp => {
            next_y = (next_y + step_for(viewport.height))
                .clamp(-max_offset.height.max(0.0), 0.0);
        }
        accesskit::Action::ScrollDown => {
            next_y = (next_y - step_for(viewport.height))
                .clamp(-max_offset.height.max(0.0), 0.0);
        }
        accesskit::Action::ScrollLeft => {
            next_x = (next_x + step_for(viewport.width))
                .clamp(-max_offset.width.max(0.0), 0.0);
        }
        accesskit::Action::ScrollRight => {
            next_x = (next_x - step_for(viewport.width))
                .clamp(-max_offset.width.max(0.0), 0.0);
        }
        _ => {}
    }
    point(next_x, next_y)
}

fn scaled_accesskit_rect(
    bounds: Bounds<Pixels>,
    scale: f32,
) -> accesskit::Rect {
    let s = f64::from(scale.max(0.1));
    accesskit::Rect {
        x0: f64::from(f32::from(bounds.origin.x)) * s,
        y0: f64::from(f32::from(bounds.origin.y)) * s,
        x1: f64::from(f32::from(bounds.origin.x + bounds.size.width)) * s,
        y1: f64::from(f32::from(bounds.origin.y + bounds.size.height)) * s,
    }
}

fn compute_overflow_max<H: ScrollbarHandle>(
    handle: &H,
) -> (Size<f32>, Size<f32>, Point<f32>) {
    let vp = handle.viewport_bounds();
    let content = handle.content_size();
    let offset = handle.offset();
    let vp_size = Size {
        width: f32::from(vp.size.width).max(0.0),
        height: f32::from(vp.size.height).max(0.0),
    };
    let max_size = Size {
        width: (f32::from(content.width) - vp_size.width).max(0.0),
        height: (f32::from(content.height) - vp_size.height).max(0.0),
    };
    let offset_px = point(f32::from(offset.x), f32::from(offset.y));
    (vp_size, max_size, offset_px)
}

pub(super) struct ScrollA11yPrepaint<P> {
    inner: P,
    scale_factor: f32,
    view_id: EntityId,
    v_bar_node_id: Option<accesskit::NodeId>,
    h_bar_node_id: Option<accesskit::NodeId>,
}

fn apply_scroll_step<H: ScrollbarHandle>(
    handle: &H,
    action: accesskit::Action,
    data: Option<&accesskit::ActionData>,
) {
    let (vp, max, current) = compute_overflow_max(handle);
    let unit = match data {
        Some(accesskit::ActionData::ScrollUnit(u)) => Some(*u),
        _ => None,
    };
    let next = step_scroll_offset(current, max, vp, action, unit);
    handle.set_offset(point(px(next.x), px(next.y)));
}

pub(super) fn attach_parent_scroll_actions<
    H: ScrollbarHandle + Clone + 'static,
>(
    mut el: Stateful<gpui::Div>,
    handle: H,
    axis: ScrollbarAxis,
    view_id: EntityId,
) -> Stateful<gpui::Div> {
    if axis.has_vertical() {
        for action in
            [accesskit::Action::ScrollUp, accesskit::Action::ScrollDown]
        {
            let handle = handle.clone();
            el = el.on_a11y_action(action, move |data, win, cx| {
                apply_scroll_step(&handle, action, data);
                cx.notify(view_id);
                win.refresh();
            });
        }
    }
    if axis.has_horizontal() {
        for action in [
            accesskit::Action::ScrollLeft,
            accesskit::Action::ScrollRight,
        ] {
            let handle = handle.clone();
            el = el.on_a11y_action(action, move |data, win, cx| {
                apply_scroll_step(&handle, action, data);
                cx.notify(view_id);
                win.refresh();
            });
        }
    }
    el.on_a11y_action(
        accesskit::Action::SetScrollOffset,
        move |data, win, cx| {
            let Some(accesskit::ActionData::SetScrollOffset(target)) = data
            else {
                return;
            };
            let scale = win.scale_factor();
            let (_, max, mut next) = compute_overflow_max(&handle);
            if axis.has_horizontal() {
                next.x = accesskit_offset_to_gpui(target.x, max.width, scale);
            }
            if axis.has_vertical() {
                next.y = accesskit_offset_to_gpui(target.y, max.height, scale);
            }
            handle.set_offset(point(px(next.x), px(next.y)));
            cx.notify(view_id);
            win.refresh();
        },
    )
}

/// Element adapter that exposes AccessKit `Role::ScrollView` + scroll metrics +
/// synthetic `Role::ScrollBar` nodes for any GPUI element backed by a
/// [`ScrollbarHandle`] (`ScrollHandle`, `ListState`, or `UniformListScrollHandle`).
pub(super) struct ScrollA11yHost<H, E> {
    a11y_id: ElementId,
    handle: H,
    axis: ScrollbarAxis,
    label: Option<SharedString>,
    element: E,
}

impl<H, E> ScrollA11yHost<H, E>
where
    H: ScrollbarHandle + Clone + 'static,
    E: Element,
{
    pub(super) const fn new(
        a11y_id: ElementId,
        handle: H,
        axis: ScrollbarAxis,
        label: Option<SharedString>,
        element: E,
    ) -> Self {
        Self {
            a11y_id,
            handle,
            axis,
            label,
            element,
        }
    }
}

impl<H, E> Element for ScrollA11yHost<H, E>
where
    H: ScrollbarHandle + Clone + 'static,
    E: Element + 'static,
{
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = ScrollA11yPrepaint<E::PrepaintState>;

    fn id(&self) -> Option<ElementId> {
        self.element.id().or_else(|| Some(self.a11y_id.clone()))
    }

    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(accesskit::Role::ScrollView)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
        node.set_clips_children();
        if let Some(label) = &self.label {
            node.set_label(label.as_ref());
        }
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let inner =
            self.element
                .prepaint(id, inspector_id, bounds, state, window, cx);
        ScrollA11yPrepaint {
            inner,
            scale_factor: window.scale_factor(),
            view_id: window.current_view(),
            v_bar_node_id: None,
            h_bar_node_id: None,
        }
    }

    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder<'_>,
    ) {
        self.element
            .a11y_synthetic_children(&mut state.inner, builder);
        let vp = self.handle.viewport_bounds();
        let (vp_size, max, offset_px) = compute_overflow_max(&self.handle);
        let v_scrollable =
            self.axis.has_vertical() && max.height > MIN_SCROLL_OVERFLOW_PX;
        let h_scrollable =
            self.axis.has_horizontal() && max.width > MIN_SCROLL_OVERFLOW_PX;

        if v_scrollable {
            let (y_min, y_pos, y_max) = gpui_offset_to_accesskit(
                offset_px.y,
                max.height,
                state.scale_factor,
            );
            let parent = builder.parent_node();
            parent.set_scroll_y_min(y_min);
            parent.set_scroll_y(y_pos);
            parent.set_scroll_y_max(y_max);
            parent.add_action(accesskit::Action::ScrollUp);
            parent.add_action(accesskit::Action::ScrollDown);
            parent.add_action(accesskit::Action::SetScrollOffset);

            let mut vbar = accesskit::Node::new(accesskit::Role::ScrollBar);
            vbar.set_orientation(accesskit::Orientation::Vertical);
            let bar_w = px(TRACK_WIDTH_PX.min(vp_size.width));
            let bar_bounds = Bounds {
                origin: point(vp.origin.x + vp.size.width - bar_w, vp.origin.y),
                size: gpui::size(bar_w, vp.size.height),
            };
            vbar.set_bounds(scaled_accesskit_rect(
                bar_bounds,
                state.scale_factor,
            ));
            vbar.set_min_numeric_value(0.0);
            vbar.set_max_numeric_value(100.0);
            vbar.set_numeric_value(gpui_offset_to_percent(
                offset_px.y,
                max.height,
            ));
            let item_pct = ((f64::from(A11Y_SCROLL_ITEM_PX)
                / f64::from(max.height))
                * 100.0)
                .clamp(1.0, 100.0);
            let page_pct =
                ((f64::from(vp_size.height * A11Y_SCROLL_PAGE_RATIO)
                    / f64::from(max.height))
                    * 100.0)
                    .clamp(item_pct, 100.0);
            vbar.set_numeric_value_step(item_pct);
            vbar.set_numeric_value_jump(page_pct);
            vbar.add_action(accesskit::Action::SetValue);

            let v_id = builder.synthetic_node_id("vertical-scrollbar");
            if builder.push_child(v_id, vbar) {
                state.v_bar_node_id = Some(v_id);
            }
        }

        if h_scrollable {
            let (x_min, x_pos, x_max) = gpui_offset_to_accesskit(
                offset_px.x,
                max.width,
                state.scale_factor,
            );
            let parent = builder.parent_node();
            parent.set_scroll_x_min(x_min);
            parent.set_scroll_x(x_pos);
            parent.set_scroll_x_max(x_max);
            parent.add_action(accesskit::Action::ScrollLeft);
            parent.add_action(accesskit::Action::ScrollRight);
            parent.add_action(accesskit::Action::SetScrollOffset);

            let mut hbar = accesskit::Node::new(accesskit::Role::ScrollBar);
            hbar.set_orientation(accesskit::Orientation::Horizontal);
            let bar_h = px(TRACK_WIDTH_PX.min(vp_size.height));
            let bar_bounds = Bounds {
                origin: point(
                    vp.origin.x,
                    vp.origin.y + vp.size.height - bar_h,
                ),
                size: gpui::size(vp.size.width, bar_h),
            };
            hbar.set_bounds(scaled_accesskit_rect(
                bar_bounds,
                state.scale_factor,
            ));
            hbar.set_min_numeric_value(0.0);
            hbar.set_max_numeric_value(100.0);
            hbar.set_numeric_value(gpui_offset_to_percent(
                offset_px.x,
                max.width,
            ));
            let item_pct = ((f64::from(A11Y_SCROLL_ITEM_PX)
                / f64::from(max.width))
                * 100.0)
                .clamp(1.0, 100.0);
            let page_pct =
                ((f64::from(vp_size.width * A11Y_SCROLL_PAGE_RATIO)
                    / f64::from(max.width))
                    * 100.0)
                    .clamp(item_pct, 100.0);
            hbar.set_numeric_value_step(item_pct);
            hbar.set_numeric_value_jump(page_pct);
            hbar.add_action(accesskit::Action::SetValue);

            let h_id = builder.synthetic_node_id("horizontal-scrollbar");
            if builder.push_child(h_id, hbar) {
                state.h_bar_node_id = Some(h_id);
            }
        }
        if !v_scrollable {
            let parent = builder.parent_node();
            parent.remove_action(accesskit::Action::ScrollUp);
            parent.remove_action(accesskit::Action::ScrollDown);
        }
        if !h_scrollable {
            let parent = builder.parent_node();
            parent.remove_action(accesskit::Action::ScrollLeft);
            parent.remove_action(accesskit::Action::ScrollRight);
        }
        if !v_scrollable && !h_scrollable {
            builder
                .parent_node()
                .remove_action(accesskit::Action::SetScrollOffset);
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(
            id,
            inspector_id,
            bounds,
            layout,
            &mut prepaint.inner,
            window,
            cx,
        );

        if !window.is_a11y_active() {
            return;
        }

        let view_id = prepaint.view_id;

        if let Some(v_id) = prepaint.v_bar_node_id {
            let handle = self.handle.clone();
            window.on_a11y_action(
                v_id,
                accesskit::Action::SetValue,
                move |data, win, cx| {
                    let Some(accesskit::ActionData::NumericValue(pct)) = data
                    else {
                        return;
                    };
                    let (_, max, current) = compute_overflow_max(&handle);
                    let next_y = percent_to_gpui_offset(*pct, max.height);
                    handle.set_offset(point(px(current.x), px(next_y)));
                    cx.notify(view_id);
                    win.refresh();
                },
            );
        }

        if let Some(h_id) = prepaint.h_bar_node_id {
            let handle = self.handle.clone();
            window.on_a11y_action(
                h_id,
                accesskit::Action::SetValue,
                move |data, win, cx| {
                    let Some(accesskit::ActionData::NumericValue(pct)) = data
                    else {
                        return;
                    };
                    let (_, max, current) = compute_overflow_max(&handle);
                    let next_x = percent_to_gpui_offset(*pct, max.width);
                    handle.set_offset(point(px(next_x), px(current.y)));
                    cx.notify(view_id);
                    win.refresh();
                },
            );
        }
    }
}
