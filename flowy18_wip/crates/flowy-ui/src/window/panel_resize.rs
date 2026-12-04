//! Horizontal panel resize hit targets and drag math shared by dock and drawer.
use crate::{ResolvedTheme, interactive};
use gpui::{
    App, ClickEvent, CursorStyle, Div, ElementId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Styled, Window,
    div, prelude::*, px,
};

pub const PANEL_RESIZE_HIT_W: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelResizeEdge {
    Leading,
    Trailing,
}

#[derive(Clone, Copy, Debug)]
pub struct PanelResizeDrag {
    pub origin_x: f32,
    pub origin_width: f32,
    pub current_width: f32,
    pub edge: PanelResizeEdge,
    pub min: f32,
    pub max: f32,
    pub default_width: f32,
}

impl PanelResizeDrag {
    #[must_use]
    pub fn new(
        position: Point<Pixels>,
        width: f32,
        edge: PanelResizeEdge,
        min: f32,
        max: f32,
        default_width: f32,
    ) -> Self {
        let origin_width = width.clamp(min, max);
        Self {
            origin_x: f32::from(position.x),
            origin_width,
            current_width: origin_width,
            edge,
            min,
            max,
            default_width,
        }
    }

    pub fn width_at(&mut self, position: Point<Pixels>) -> f32 {
        let x = f32::from(position.x);
        let delta = match self.edge {
            PanelResizeEdge::Trailing => x - self.origin_x,
            PanelResizeEdge::Leading => self.origin_x - x,
        };
        let next = (self.origin_width + delta).clamp(self.min, self.max);
        self.current_width = next;
        next
    }
}

/// Narrow hit target on the inner edge of a sidebar or drawer column.
#[must_use]
pub fn h_resize_handle(
    id: impl Into<ElementId>,
    a11y: impl Into<SharedString>,
    theme: &ResolvedTheme,
    on_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> crate::InteractiveDiv {
    let hover_bg = theme.hairline().opacity(0.85);
    interactive(id, a11y, theme)
        .flex_none()
        .w(px(PANEL_RESIZE_HIT_W))
        .h_full()
        .cursor(CursorStyle::ResizeColumn)
        .debug_selector(|| "panel-resize-handle".into())
        .hover(move |el| el.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, {
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_mouse_down(event, window, cx);
            }
        })
        .on_click(on_click)
}

/// Full-area capture layer for an in-progress horizontal resize.
#[must_use]
pub fn panel_resize_capture(
    on_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    on_end: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id("panel-resize-capture")
        .absolute()
        .inset_0()
        .cursor(CursorStyle::ResizeColumn)
        .on_mouse_move(on_move)
        .on_mouse_up(MouseButton::Left, on_end)
}
