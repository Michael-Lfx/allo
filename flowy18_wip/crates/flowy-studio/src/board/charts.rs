//! Zero-Global GPUI interactive chart primitives for the Progress Board.
//!
//! Every chart takes an explicit [`ResolvedTheme`] snapshot and composes
//! stateless `gpui_kit::base::plot::{scale, shape}` math with window-local
//! `window.insert_hitbox` + `on_mouse_event` + `with_element_state` +
//! `prepaint_as_root`. Never calls `Theme::global(cx)`,
//! `gpui_kit::component::chart::*`, or `gpui_kit::base::plot::hover::track_hover`.

use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;

use flowy_ui::{ResolvedTheme, ui_font};
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Element, ElementId, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, LayoutId, MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels,
    Point, Rgba, Size, Style, Window, anchored, deferred, div, fill, point,
    prelude::*, px, quad, size,
};
use gpui_kit::base::plot::Curve;
use gpui_kit::base::plot::scale::{Scale, ScaleLinear, ScalePoint};
use gpui_kit::base::plot::shape::{Arc as PlotArc, Area, Line, Pie};

// ---------------------------------------------------------------------------
// Shared tooltip overlay (Zero-Global, anchored & deferred so it never clips)
// ---------------------------------------------------------------------------

fn chart_tooltip_overlay(
    x_label: &str,
    y_label: &str,
    dot_color: Rgba,
    anchor_pos: Point<Pixels>,
    theme: ResolvedTheme,
) -> AnyElement {
    let tip = div()
        .px(px(10.))
        .py(px(6.))
        .min_w(px(112.))
        .max_w(px(260.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.modal_border())
        .bg(theme.card())
        .font(ui_font())
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.))
                .text_color(theme.muted())
                .whitespace_nowrap()
                .child(x_label.to_owned()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_none()
                        .rounded(theme.radius_pill())
                        .bg(dot_color),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.ink())
                        .whitespace_nowrap()
                        .child(y_label.to_owned()),
                ),
        );

    deferred(
        anchored()
            .position(anchor_pos)
            .snap_to_window_with_margin(px(8.))
            .child(tip),
    )
    .with_priority(50)
    .into_any_element()
}

fn hover_cell(
    global_id: &GlobalElementId,
    window: &mut Window,
) -> Rc<Cell<Option<Point<Pixels>>>> {
    window.with_element_state(global_id, |prev, _| {
        let cell: Rc<Cell<Option<Point<Pixels>>>> = prev.unwrap_or_default();
        (cell.clone(), cell)
    })
}

fn wire_hover_tracking(
    global_id: Option<&GlobalElementId>,
    hitbox: Option<&Hitbox>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let (Some(global_id), Some(hitbox)) = (global_id, hitbox) else {
        return;
    };
    let cell = hover_cell(global_id, window);
    let hitbox = hitbox.clone();
    let view = window.current_view();

    let next = hitbox
        .is_hovered(window)
        .then(|| window.mouse_position() - bounds.origin);
    if cell.get() != next {
        let visibility_changed = cell.get().is_some() != next.is_some();
        cell.set(next);
        if visibility_changed {
            window.request_animation_frame();
        }
    }

    window.on_mouse_event(
        move |event: &MouseMoveEvent, _, window: &mut Window, cx: &mut App| {
            let next = hitbox
                .is_hovered(window)
                .then(|| event.position - bounds.origin);
            if cell.get() != next {
                cell.set(next);
                cx.notify(view);
            }
        },
    );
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
    if points.is_empty() || width <= 2.0 || height <= 4.0 {
        return Vec::new();
    }
    let pad_x = 4.0_f32.min(width * 0.1);
    let top_pad = 5.0_f32;
    let bottom_y = (height - 4.0).max(top_pad + 1.0);
    let max_val = points
        .iter()
        .map(|p| p.value.max(0.0))
        .fold(0.0_f32, f32::max)
        .max(1.0);

    let x_scale = ScalePoint::new(0..points.len(), [pad_x, width - pad_x]);
    let y_scale = ScaleLinear::new([0.0_f32, max_val], [bottom_y, top_pad]);

    points
        .iter()
        .enumerate()
        .map(|(idx, pt)| {
            let x = x_scale.tick_at(idx).unwrap_or(width * 0.5);
            let clamped = pt.value.max(0.0);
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

    fn nearest_point(&self, cursor_x: f32, width: f32) -> Option<usize> {
        if self.points.is_empty() {
            return None;
        }
        if self.points.len() == 1 {
            return Some(0);
        }
        let pad_x = 4.0_f32.min(width * 0.1);
        let x_scale =
            ScalePoint::new(0..self.points.len(), [pad_x, width - pad_x]);
        Some(x_scale.nearest_index(cursor_x))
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
        let cursor = hover_cell(global_id, window)
            .get()
            .map(|_| window.mouse_position())
            .filter(|mouse| bounds.contains(mouse))
            .map(|mouse| mouse - bounds.origin);

        let hovered_idx =
            cursor.and_then(|pos| self.nearest_point(f32::from(pos.x), w));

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

        wire_hover_tracking(
            global_id,
            prepaint.hitbox.as_ref(),
            bounds,
            window,
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Responsive Activity Heatmap (width derived from PrepaintBounds!)
// ---------------------------------------------------------------------------

/// Responsive column & cell geometry computed purely from measured stage width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeatmapLayout {
    pub cols: usize,
    pub cell_px: f32,
    pub gap_px: f32,
}

/// Computes pixel-locked heatmap columns (`18..=42`) and square cell size
/// (`9..=13px`) from a `PrepaintBounds`-measured container width.
#[must_use]
pub fn compute_heatmap_layout(stage_width_px: f32) -> HeatmapLayout {
    let avail = (stage_width_px - 22.0).max(220.0);
    let gap_px = 3.0_f32;
    let raw_cols = ((avail + gap_px) / 15.0).floor() as i32;
    let cols = raw_cols.clamp(18, 42) as usize;
    let raw_cell = (cols.saturating_sub(1) as f32)
        .mul_add(-gap_px, avail)
        .div_euclid(cols as f32);
    let cell_px = raw_cell.clamp(9.0, 13.0);
    HeatmapLayout {
        cols,
        cell_px,
        gap_px,
    }
}

/// One cell plotted on [`InteractiveHeatmapGrid`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatmapCell {
    pub x_label: String,
    pub y_label: String,
    pub level: u8,
    pub is_future: bool,
}

/// GPU-painted responsive 7-row heatmap grid with hover outline & X/Y tooltip.
pub struct InteractiveHeatmapGrid {
    id: ElementId,
    cells: Vec<HeatmapCell>,
    layout: HeatmapLayout,
    green_scale: bool,
    theme: ResolvedTheme,
}

impl InteractiveHeatmapGrid {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        cells: Vec<HeatmapCell>,
        layout: HeatmapLayout,
        green_scale: bool,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            id: id.into(),
            cells,
            layout,
            green_scale,
            theme,
        }
    }

    fn grid_size(&self) -> Size<Pixels> {
        let step = self.layout.cell_px + self.layout.gap_px;
        let width =
            (self.layout.cols as f32).mul_add(step, -self.layout.gap_px);
        let height = 7.0_f32.mul_add(step, -self.layout.gap_px);
        size(px(width.max(1.0)), px(height.max(1.0)))
    }

    fn hit_cell(&self, rel: Point<Pixels>) -> Option<usize> {
        let step = self.layout.cell_px + self.layout.gap_px;
        let x = f32::from(rel.x);
        let y = f32::from(rel.y);
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let col = (x / step).floor() as usize;
        let row = (y / step).floor() as usize;
        if col >= self.layout.cols || row >= 7 {
            return None;
        }
        let idx = col * 7 + row;
        self.cells.get(idx).filter(|c| !c.is_future).map(|_| idx)
    }
}

pub struct HeatmapPrepaint {
    hitbox: Option<Hitbox>,
    hovered_idx: Option<usize>,
    tooltip: Option<AnyElement>,
}

impl Element for InteractiveHeatmapGrid {
    type RequestLayoutState = ();
    type PrepaintState = HeatmapPrepaint;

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
        let grid = self.grid_size();
        let style = Style {
            size: Size {
                width: grid.width.into(),
                height: grid.height.into(),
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
        let Some(global_id) = global_id else {
            return HeatmapPrepaint {
                hitbox: None,
                hovered_idx: None,
                tooltip: None,
            };
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let cursor = hover_cell(global_id, window)
            .get()
            .map(|_| window.mouse_position())
            .filter(|mouse| bounds.contains(mouse))
            .map(|mouse| mouse - bounds.origin);
        let hovered_idx = cursor.and_then(|pos| self.hit_cell(pos));

        let dot_color = if self.green_scale {
            self.theme.viz_green()
        } else {
            self.theme.viz_blue()
        };
        let step = self.layout.cell_px + self.layout.gap_px;
        let tooltip = hovered_idx.and_then(|idx| {
            let cell = self.cells.get(idx)?;
            let col = idx / 7;
            let row = idx % 7;
            let anchor = point(
                bounds.origin.x
                    + px((col as f32).mul_add(step, self.layout.cell_px)),
                bounds.origin.y + px((row as f32).mul_add(step, -46.0)),
            );
            let mut overlay = chart_tooltip_overlay(
                &cell.x_label,
                &cell.y_label,
                dot_color,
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

        HeatmapPrepaint {
            hitbox: Some(hitbox),
            hovered_idx,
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
        let step = self.layout.cell_px + self.layout.gap_px;
        let cell_sz = size(px(self.layout.cell_px), px(self.layout.cell_px));

        for (idx, cell) in self.cells.iter().enumerate() {
            let col = idx / 7;
            let row = idx % 7;
            if col >= self.layout.cols {
                break;
            }
            let color = if cell.is_future {
                self.theme.heatmap_blue(0).opacity(0.25)
            } else if self.green_scale {
                self.theme.heatmap_green(cell.level)
            } else {
                self.theme.heatmap_blue(cell.level)
            };
            let is_hovered = prepaint.hovered_idx == Some(idx);
            let origin = point(
                bounds.origin.x + px((col as f32) * step),
                bounds.origin.y + px((row as f32) * step),
            );
            window.paint_quad(quad(
                Bounds::new(origin, cell_sz),
                px(2.5),
                Hsla::from(color),
                if is_hovered { px(1.5) } else { px(0.) },
                if is_hovered {
                    Hsla::from(self.theme.ink())
                } else {
                    gpui::transparent_black()
                },
                BorderStyle::Solid,
            ));
        }

        wire_hover_tracking(
            global_id,
            prepaint.hitbox.as_ref(),
            bounds,
            window,
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Interactive Vertical Bar Chart (12w/12m Trends, 24h Rhythm, Turn Mini-Bars)
// ---------------------------------------------------------------------------

/// One vertical column on [`InteractiveBarChart`].
#[derive(Clone, Debug, PartialEq)]
pub struct BarDatum {
    pub x_label: String,
    pub y_label: String,
    pub value: f32,
    pub color: Rgba,
}

type BarClickCallback = Box<dyn Fn(usize, &mut Window, &mut App) + 'static>;

/// Zero-Global interactive vertical bar chart with hover highlight & X/Y tooltip.
pub struct InteractiveBarChart {
    id: ElementId,
    bars: Vec<BarDatum>,
    height: Pixels,
    gap_px: f32,
    show_track: bool,
    theme: ResolvedTheme,
    on_click: Option<BarClickCallback>,
}

impl InteractiveBarChart {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        bars: Vec<BarDatum>,
        height: Pixels,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            id: id.into(),
            bars,
            height,
            gap_px: 4.0,
            show_track: true,
            theme,
            on_click: None,
        }
    }

    #[must_use]
    pub const fn gap(mut self, gap_px: f32) -> Self {
        self.gap_px = gap_px;
        self
    }

    #[must_use]
    pub const fn show_track(mut self, show: bool) -> Self {
        self.show_track = show;
        self
    }

    #[must_use]
    pub fn on_bar_click(
        mut self,
        cb: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(cb));
        self
    }

    fn hit_bar(&self, rel_x: f32, width: f32) -> Option<usize> {
        let count = self.bars.len();
        if count == 0 || width <= 1.0 || rel_x < 0.0 || rel_x > width {
            return None;
        }
        let step = width / (count as f32);
        let idx = (rel_x / step).floor() as usize;
        (idx < count).then_some(idx)
    }
}

pub struct BarChartPrepaint {
    hitbox: Option<Hitbox>,
    hovered_idx: Option<usize>,
    tooltip: Option<AnyElement>,
}

impl Element for InteractiveBarChart {
    type RequestLayoutState = ();
    type PrepaintState = BarChartPrepaint;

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
        let Some(global_id) = global_id else {
            return BarChartPrepaint {
                hitbox: None,
                hovered_idx: None,
                tooltip: None,
            };
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let cursor = hover_cell(global_id, window)
            .get()
            .map(|_| window.mouse_position())
            .filter(|mouse| bounds.contains(mouse))
            .map(|mouse| mouse - bounds.origin);
        let w = f32::from(bounds.size.width);
        let hovered_idx =
            cursor.and_then(|pos| self.hit_bar(f32::from(pos.x), w));

        let tooltip = hovered_idx.and_then(|idx| {
            let bar = self.bars.get(idx)?;
            let count = self.bars.len().max(1) as f32;
            let bar_cx = ((idx as f32) + 0.5) * (w / count);
            let anchor = point(
                bounds.origin.x + px(bar_cx + 8.0),
                bounds.origin.y - px(46.0),
            );
            let mut overlay = chart_tooltip_overlay(
                &bar.x_label,
                &bar.y_label,
                bar.color,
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

        BarChartPrepaint {
            hitbox: Some(hitbox),
            hovered_idx,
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
        let count = self.bars.len();
        if count > 0 {
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(4.0);
            let max_val = self
                .bars
                .iter()
                .map(|b| b.value.max(0.0))
                .fold(0.0_f32, f32::max)
                .max(1.0);
            let total_gap = self.gap_px * (count.saturating_sub(1) as f32);
            let slot_w = ((w - total_gap) / (count as f32)).max(2.0);
            let bar_w = slot_w.min(28.0);

            for (idx, bar) in self.bars.iter().enumerate() {
                let slot_x = (idx as f32) * (slot_w + self.gap_px);
                let bx = (slot_w - bar_w).mul_add(0.5, slot_x);
                let is_hovered = prepaint.hovered_idx == Some(idx);

                if self.show_track {
                    window.paint_quad(quad(
                        Bounds::new(
                            point(bounds.origin.x + px(bx), bounds.origin.y),
                            size(px(bar_w), px(h)),
                        ),
                        px(4.),
                        Hsla::from(self.theme.heatmap_blue(0)),
                        px(0.),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }

                let clamped = bar.value.max(0.0);
                let fill_h = if clamped > 0.0 {
                    ((clamped / max_val) * h).max(4.0).min(h)
                } else if !self.show_track {
                    3.0
                } else {
                    0.0
                };
                if fill_h > 0.0 {
                    let color = if clamped <= 0.0 {
                        self.theme.heatmap_blue(0)
                    } else if is_hovered {
                        bar.color
                    } else {
                        bar.color.opacity(0.84)
                    };
                    window.paint_quad(quad(
                        Bounds::new(
                            point(
                                bounds.origin.x + px(bx),
                                bounds.origin.y + px(h - fill_h),
                            ),
                            size(px(bar_w), px(fill_h)),
                        ),
                        px(3.5),
                        Hsla::from(color),
                        if is_hovered { px(1.) } else { px(0.) },
                        if is_hovered {
                            Hsla::from(self.theme.ink().opacity(0.5))
                        } else {
                            gpui::transparent_black()
                        },
                        BorderStyle::Solid,
                    ));
                }
            }
        }

        wire_hover_tracking(
            global_id,
            prepaint.hitbox.as_ref(),
            bounds,
            window,
        );

        if let (Some(hitbox), Some(on_click)) =
            (prepaint.hitbox.as_ref(), self.on_click.take())
        {
            let hitbox = hitbox.clone();
            let count = self.bars.len();
            let width = f32::from(bounds.size.width).max(1.0);
            window.on_mouse_event(
                move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble() || !hitbox.is_hovered(window) {
                        return;
                    }
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    if count > 0 && rel_x >= 0.0 && rel_x <= width {
                        let idx = ((rel_x / (width / (count as f32))).floor()
                            as usize)
                            .min(count - 1);
                        on_click(idx, window, cx);
                    }
                },
            );
        }

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Interactive Donut Chart (slim 7.5px-10px ring, Arc hit-test + tooltip)
// ---------------------------------------------------------------------------

/// One slice plotted on [`InteractiveDonut`].
#[derive(Clone, Debug, PartialEq)]
pub struct DonutSlice {
    pub label: String,
    pub detail: String,
    pub value: f32,
    pub color: Rgba,
}

/// Zero-Global interactive donut chart built on `gpui_kit::base::plot::shape::{Pie, Arc}`.
pub struct InteractiveDonut {
    id: ElementId,
    slices: Vec<DonutSlice>,
    diameter: f32,
    thickness: f32,
    center_primary: String,
    center_secondary: String,
    theme: ResolvedTheme,
}

impl InteractiveDonut {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        slices: Vec<DonutSlice>,
        diameter: f32,
        thickness: f32,
        center_primary: impl Into<String>,
        center_secondary: impl Into<String>,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            id: id.into(),
            slices,
            diameter: diameter.max(48.0),
            thickness: thickness.clamp(6.0, 12.0),
            center_primary: center_primary.into(),
            center_secondary: center_secondary.into(),
            theme,
        }
    }
}

pub struct DonutPrepaint {
    hitbox: Option<Hitbox>,
    hovered_slice: Option<usize>,
    center_label: AnyElement,
    tooltip: Option<AnyElement>,
}

impl Element for InteractiveDonut {
    type RequestLayoutState = ();
    type PrepaintState = DonutPrepaint;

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
        let side = px(self.diameter);
        let style = Style {
            size: Size {
                width: side.into(),
                height: side.into(),
            },
            flex_shrink: 0.0,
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
        let primary_size = if self.diameter >= 110.0 { 18.0 } else { 12.0 };
        let mut center_label = div()
            .w(bounds.size.width)
            .h(bounds.size.height)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .font(ui_font())
            .child(
                div()
                    .text_size(px(primary_size))
                    .line_height(px(primary_size + 4.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(self.theme.ink())
                    .child(self.center_primary.clone()),
            )
            .when(!self.center_secondary.is_empty(), |col| {
                col.child(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(12.))
                        .text_color(self.theme.muted())
                        .child(self.center_secondary.clone()),
                )
            })
            .into_any_element();
        center_label.prepaint_as_root(
            bounds.origin,
            bounds.size.into(),
            window,
            cx,
        );

        let Some(global_id) = global_id else {
            return DonutPrepaint {
                hitbox: None,
                hovered_slice: None,
                center_label,
                tooltip: None,
            };
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let cursor = hover_cell(global_id, window)
            .get()
            .map(|_| window.mouse_position())
            .filter(|mouse| bounds.contains(mouse));

        let outer_r = self.diameter.mul_add(0.5, -3.0).max(10.0);
        let inner_r = (outer_r - self.thickness).max(4.0);
        let pie = Pie::new()
            .value(|s: &DonutSlice| (s.value > 0.0).then_some(s.value))
            .pad_angle(0.015);
        let arcs = pie.arcs(&self.slices);
        let arc_shape = PlotArc::new()
            .inner_radius(inner_r)
            .outer_radius(outer_r + 2.0);

        let hovered_slice = cursor.and_then(|mouse| {
            let pt = point(f32::from(mouse.x), f32::from(mouse.y));
            arcs.iter()
                .find(|arc| arc_shape.contains(arc, pt, &bounds))
                .map(|arc| arc.index)
        });

        let tooltip = hovered_slice.and_then(|idx| {
            let slice = self.slices.get(idx)?;
            let anchor = point(
                bounds.origin.x + bounds.size.width + px(8.),
                bounds.origin.y + px(8.),
            );
            let mut overlay = chart_tooltip_overlay(
                &slice.label,
                &slice.detail,
                slice.color,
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

        DonutPrepaint {
            hitbox: Some(hitbox),
            hovered_slice,
            center_label,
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
        let outer_r = self.diameter.mul_add(0.5, -3.0).max(10.0);
        let inner_r = (outer_r - self.thickness).max(4.0);
        let base_arc =
            PlotArc::new().inner_radius(inner_r).outer_radius(outer_r);

        // Neutral backdrop track ring
        let track_data = [1.0_f32];
        let track_pie = Pie::new().value(|v: &f32| Some(*v)).end_angle(TAU);
        for track in track_pie.arcs(&track_data) {
            base_arc.paint(
                &track,
                Hsla::from(self.theme.soft()),
                &bounds,
                window,
            );
        }

        let pie = Pie::new()
            .value(|s: &DonutSlice| (s.value > 0.0).then_some(s.value))
            .pad_angle(0.015);
        for arc in pie.arcs(&self.slices) {
            let is_hovered = prepaint.hovered_slice == Some(arc.index);
            let shape = if is_hovered {
                PlotArc::new()
                    .inner_radius((inner_r - 1.0).max(2.0))
                    .outer_radius(outer_r + 1.5)
            } else {
                PlotArc::new().inner_radius(inner_r).outer_radius(outer_r)
            };
            let fill_color = if prepaint.hovered_slice.is_some() && !is_hovered
            {
                arc.data.color.opacity(0.68)
            } else {
                arc.data.color
            };
            shape.paint(&arc, Hsla::from(fill_color), &bounds, window);
        }

        prepaint.center_label.paint(window, cx);

        wire_hover_tracking(
            global_id,
            prepaint.hitbox.as_ref(),
            bounds,
            window,
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Horizontal Proportional Bar Row (Monochrome Tonal Rank or Botanical Hue)
// ---------------------------------------------------------------------------

/// Renders a clean horizontal bar row with label, trailing value, and fill track.
#[must_use]
pub fn proportional_hbar_row(
    label: String,
    trailing: String,
    ratio_0_to_1: f32,
    fill_color: Rgba,
    theme: ResolvedTheme,
) -> AnyElement {
    let pct = ratio_0_to_1.clamp(0.0, 1.0);
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(theme.helper_size())
                        .line_height(px(16.))
                        .text_color(theme.ink())
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(theme.muted())
                        .child(trailing),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(7.))
                .rounded(theme.radius_pill())
                .bg(theme.canvas())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(pct))
                        .rounded(theme.radius_pill())
                        .bg(fill_color),
                ),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 6. Orchestration Tree Bezier Edge Backdrop Canvas (Single-Session Hero)
// ---------------------------------------------------------------------------

/// Visual tone for one orchestration tree branch connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeTone {
    Running,
    Decision,
    Error,
    Calm,
}

/// GPU-painted cubic bezier connector column bridging Router -> Child Works.
pub struct OrchestrationEdgeColumn {
    tones: Vec<EdgeTone>,
    theme: ResolvedTheme,
    pulse_alpha: f32,
}

impl OrchestrationEdgeColumn {
    #[must_use]
    pub const fn new(
        tones: Vec<EdgeTone>,
        theme: ResolvedTheme,
        pulse_alpha: f32,
    ) -> Self {
        Self {
            tones,
            theme,
            pulse_alpha: pulse_alpha.clamp(0.35, 1.0),
        }
    }
}

impl Element for OrchestrationEdgeColumn {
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: Size {
                width: px(40.).into(),
                height: gpui::relative(1.0).into(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let count = self.tones.len();
        if count == 0 {
            return;
        }
        let x0 = f32::from(bounds.origin.x);
        let x1 = x0 + f32::from(bounds.size.width);
        let y0 = f32::from(bounds.origin.y);
        let h = f32::from(bounds.size.height).max(1.0);
        let mid_y = h.mul_add(0.5, y0);
        let ctrl_dx = (x1 - x0) * 0.52;

        for (idx, tone) in self.tones.iter().enumerate() {
            let target_y =
                (((idx as f32) + 0.5) / (count as f32)).mul_add(h, y0);
            let (stroke_w, color) = match tone {
                EdgeTone::Running => {
                    (2.0_f32, self.theme.viz_blue().opacity(self.pulse_alpha))
                }
                EdgeTone::Decision => {
                    (2.0_f32, self.theme.viz_warn().opacity(self.pulse_alpha))
                }
                EdgeTone::Error => (1.8_f32, self.theme.danger().opacity(0.85)),
                EdgeTone::Calm => (1.3_f32, self.theme.control_border()),
            };
            let mut builder = PathBuilder::stroke(px(stroke_w));
            builder.move_to(point(px(x0), px(mid_y)));
            builder.cubic_bezier_to(
                point(px(x1), px(target_y)),
                point(px(x0 + ctrl_dx), px(mid_y)),
                point(px(x1 - ctrl_dx), px(target_y)),
            );
            if let Ok(path) = builder.build() {
                window.paint_path(path, Hsla::from(color));
            }
        }
    }
}
