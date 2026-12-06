//! Interactive X/Y crosshair sparkline chart primitive.

use flowy_ui::ResolvedTheme;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Element, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, Pixels, Rgba,
    Size, Style, Window, fill, point, px, quad, size,
};
use gpui_kit::base::plot::Curve;
use gpui_kit::base::plot::scale::{Scale, ScaleLinear, ScalePoint};
use gpui_kit::base::plot::shape::{Area, Line};

use super::{
    chart_tooltip_overlay, hover_index_cell, sanitize_non_negative,
    wire_discrete_hover,
};

fn sparkline_nearest_index(
    point_count: usize,
    cursor_x: f32,
    width: f32,
) -> Option<usize> {
    if point_count == 0
        || !cursor_x.is_finite()
        || !width.is_finite()
        || width <= 2.0
    {
        return None;
    }
    if point_count == 1 {
        return Some(0);
    }
    let pad_x = 4.0_f32.min(width * 0.1);
    let x_scale = ScalePoint::new(0..point_count, [pad_x, width - pad_x]);
    Some(x_scale.nearest_index(cursor_x))
}

// ---------------------------------------------------------------------------
// 1. Interactive X/Y Crosshair Sparkline
// ---------------------------------------------------------------------------

/// One data point plotted on [`InteractiveSparkline`].
#[derive(Clone, Debug, PartialEq)]
pub struct SparkPoint {
    pub x_label: String,
    pub y_label: String,
    pub value: f32,
}

/// Pure normalized geometry calculation for sparkline points (strictly >= 0).
#[must_use]
pub fn sparkline_coords(
    points: &[SparkPoint],
    width: f32,
    height: f32,
) -> Vec<(f32, f32)> {
    if points.is_empty()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 2.0
        || height <= 4.0
    {
        return Vec::new();
    }
    let pad_x = 4.0_f32.min(width * 0.1);
    let top_pad = 5.0_f32;
    let bottom_y = (height - 4.0).max(top_pad + 1.0);
    let max_val = points
        .iter()
        .map(|p| sanitize_non_negative(p.value))
        .fold(0.0_f32, f32::max)
        .max(1.0);

    let x_scale = ScalePoint::new(0..points.len(), [pad_x, width - pad_x]);
    let y_scale = ScaleLinear::new([0.0_f32, max_val], [bottom_y, top_pad]);

    points
        .iter()
        .enumerate()
        .map(|(idx, pt)| {
            let x = x_scale.tick_at(idx).unwrap_or(width * 0.5);
            let clamped = sanitize_non_negative(pt.value);
            let y = y_scale.tick(&clamped).unwrap_or(bottom_y);
            (x, y)
        })
        .collect()
}

/// Stateless Zero-Global interactive sparkline with crosshair, dot, and tooltip.
pub struct InteractiveSparkline {
    id: ElementId,
    points: Vec<SparkPoint>,
    color: Rgba,
    theme: ResolvedTheme,
    height: Pixels,
}

impl InteractiveSparkline {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        points: Vec<SparkPoint>,
        color: Rgba,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            id: id.into(),
            points,
            color,
            theme,
            height: px(42.),
        }
    }
}

pub struct SparklinePrepaint {
    hitbox: Option<Hitbox>,
    hovered_idx: Option<usize>,
    coords: Vec<(f32, f32)>,
    tooltip: Option<AnyElement>,
}

impl Element for InteractiveSparkline {
    type RequestLayoutState = ();
    type PrepaintState = SparklinePrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: Size {
                width: gpui::relative(1.0).into(),
                height: self.height.into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let coords = sparkline_coords(&self.points, w, h);

        let Some(global_id) = global_id else {
            return SparklinePrepaint {
                hitbox: None,
                hovered_idx: None,
                coords,
                tooltip: None,
            };
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let hovered_idx = hover_index_cell(global_id, window)
            .get()
            .filter(|&idx| idx < self.points.len());

        let tooltip = hovered_idx.and_then(|idx| {
            let pt = self.points.get(idx)?;
            let &(px_x, _) = coords.get(idx)?;
            let anchor = point(
                bounds.origin.x + px(px_x + 10.),
                bounds.origin.y - px(44.),
            );
            let mut overlay = chart_tooltip_overlay(
                &pt.x_label,
                &pt.y_label,
                self.color,
                anchor,
                self.theme,
            );
            overlay.prepaint_as_root(
                bounds.origin,
                bounds.size.into(),
                window,
                cx,
            );
            Some(overlay)
        });

        SparklinePrepaint {
            hitbox: Some(hitbox),
            hovered_idx,
            coords,
            tooltip,
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let pad_x = 4.0_f32.min(w * 0.1);
        let bottom_y = (h - 4.0).max(6.0);

        // Baseline hairline
        window.paint_quad(fill(
            Bounds::new(
                point(
                    bounds.origin.x + px(pad_x),
                    bounds.origin.y + px(bottom_y),
                ),
                size(px(pad_x.mul_add(-2.0, w).max(0.0)), px(1.)),
            ),
            self.theme.hairline(),
        ));

        if prepaint.coords.len() >= 2 {
            let wash_alpha = if self.theme.dark { 0.18 } else { 0.13 };
            let area = Area::new()
                .data(prepaint.coords.clone())
                .x(|p| Some(p.0))
                .y0(bottom_y)
                .y1(|p| Some(p.1))
                .curve(Curve::Linear)
                .fill(Hsla::from(self.color.opacity(wash_alpha)))
                .stroke(gpui::transparent_black());
            area.paint(&bounds, window);

            let line = Line::new()
                .data(prepaint.coords.clone())
                .x(|p| Some(p.0))
                .y(|p| Some(p.1))
                .curve(Curve::Linear)
                .stroke(Hsla::from(self.color))
                .stroke_width(px(1.8));
            line.paint(&bounds, window);
        }

        // Crosshair vertical line on hover
        if let Some(idx) = prepaint.hovered_idx
            && let Some(&(hx, _)) = prepaint.coords.get(idx)
        {
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.origin.x + px(hx - 0.5),
                        bounds.origin.y + px(3.),
                    ),
                    size(px(1.), px((bottom_y - 3.0).max(1.0))),
                ),
                self.color.opacity(0.65),
            ));
        }

        // Active dot (hovered datum or trailing datum; zero glow halo)
        let dot_idx = prepaint
            .hovered_idx
            .or_else(|| prepaint.coords.len().checked_sub(1));
        if let Some(idx) = dot_idx
            && let Some(&(dx, dy)) = prepaint.coords.get(idx)
        {
            let radius = if prepaint.hovered_idx.is_some() {
                3.5_f32
            } else {
                2.8_f32
            };
            let diameter = radius * 2.0;
            window.paint_quad(quad(
                Bounds::new(
                    point(
                        bounds.origin.x + px(dx - radius),
                        bounds.origin.y + px(dy - radius),
                    ),
                    size(px(diameter), px(diameter)),
                ),
                px(radius),
                Hsla::from(self.color),
                px(1.),
                Hsla::from(self.theme.card()),
                BorderStyle::Solid,
            ));
        }

        let point_count = self.points.len();
        wire_discrete_hover(
            global_id,
            prepaint.hitbox.as_ref(),
            window,
            move |pos| {
                sparkline_nearest_index(
                    point_count,
                    f32::from(pos.x - bounds.origin.x),
                    w,
                )
            },
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}
