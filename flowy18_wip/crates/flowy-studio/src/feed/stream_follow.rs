//! Ease line wraps without writing to `ListState`. The list keeps its real
//! bottom sentinel and all rows (including hit targets) move together.
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Size, Window, point, px,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

#[derive(Default)]
struct Glide {
    previous: Option<Size<Pixels>>,
    started: Option<Instant>,
    distance: Pixels,
}

impl Glide {
    fn sample(&mut self, size: Size<Pixels>, now: Instant) -> Pixels {
        let Some(old) = self.previous.replace(size) else {
            return px(0.);
        };
        let growth = size.height - old.height;
        // No interpolation across reflows, replacements or a large paste.
        if size.width != old.width || growth < px(0.) || growth > px(64.) {
            self.started = None;
            return px(0.);
        }
        let mut offset = self.started.map_or(px(0.), |at| {
            let progress = now.duration_since(at).as_secs_f32()
                / crate::motion::FAST.as_secs_f32();
            self.distance * (1. - progress).max(0.).powi(2)
        });
        if growth > px(0.) {
            // Stay inside the list's bottom padding, even for rapid wraps.
            offset = (offset + growth).min(px(30.));
            self.started = Some(now);
            self.distance = offset;
        }
        if offset < px(0.5) {
            self.started = None;
            return px(0.);
        }
        offset
    }
}

pub(super) struct Frame {
    live: u64,
    glide: gpui::Entity<RefCell<Glide>>,
    layout: Cell<Option<LayoutId>>,
    offset: Cell<Option<Pixels>>,
}

impl Frame {
    pub(super) fn new(
        live: u64,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<Self> {
        Rc::new(Self {
            live,
            glide: window.use_keyed_state(
                ("stream-glide", live),
                cx,
                |_, _| RefCell::default(),
            ),
            layout: Cell::default(),
            offset: Cell::default(),
        })
    }

    pub(super) fn wrap(
        self: &Rc<Self>,
        id: u64,
        child: AnyElement,
    ) -> AnyElement {
        Row {
            child,
            live: id == self.live,
            frame: self.clone(),
        }
        .into_any_element()
    }
}

struct Row {
    child: AnyElement,
    live: bool,
    frame: Rc<Frame>,
}

impl Element for Row {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.child.request_layout(window, cx);
        if self.live {
            self.frame.layout.set(Some(layout));
        }
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // List has laid out all visible rows before prepainting the first.
        let frame = &self.frame;
        let offset = frame.offset.get().unwrap_or_else(|| {
            let Some(layout) = frame.layout.get() else {
                return px(0.);
            };
            let size = window.layout_bounds(layout).size;
            let value = frame
                .glide
                .read(cx)
                .borrow_mut()
                .sample(size, Instant::now());
            frame.offset.set(Some(value));
            if value > px(0.) {
                window.request_animation_frame();
            }
            value
        });
        window.with_element_offset(point(px(0.), offset), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_wraps_merge_then_settle_without_rebound() {
        let mut glide = Glide::default();
        let now = Instant::now();
        let size = |h| gpui::size(px(400.), px(h));
        assert_eq!(glide.sample(size(40.), now), px(0.));
        assert_eq!(glide.sample(size(60.), now), px(20.));
        let half = now + crate::motion::FAST / 2;
        assert_eq!(glide.sample(size(60.), half), px(5.));
        assert_eq!(glide.sample(size(80.), half), px(25.));
        assert_eq!(glide.sample(size(80.), half + crate::motion::FAST), px(0.));
        assert_eq!(
            glide.sample(size(800.), half + crate::motion::FAST),
            px(0.)
        );
        assert!(glide.started.is_none());
    }
}
