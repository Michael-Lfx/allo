//! Responsive activity heatmap grid chart primitive.

use flowy_ui::ResolvedTheme;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Element, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, Pixels, Point,
    Size, Style, Window, point, px, quad, size,
};

use super::{chart_tooltip_overlay, hover_index_cell, wire_discrete_hover};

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
    let safe_width = if stage_width_px.is_finite() {
        stage_width_px.clamp(0.0, 10_000.0)
    } else {
        220.0
    };
    let avail = (safe_width - 28.0).max(220.0);
    let gap_px = 3.0_f32;
    let raw_cols = ((avail + gap_px) / 15.0).floor() as i32;
    let cols = raw_cols.clamp(18, 42) as usize;
    let raw_cell = (cols.saturating_sub(1) as f32)
        .mul_add(-gap_px, avail)
        .div_euclid(cols as f32);
    let cell_px = if raw_cell.is_finite() {
        raw_cell.clamp(9.0, 13.0)
    } else {
        9.0
    };
    HeatmapLayout {
        cols,
        cell_px,
        gap_px,
    }
}

fn heatmap_hit_cell(
    layout: HeatmapLayout,
    active_flags: &[bool],
    rel: Point<Pixels>,
) -> Option<usize> {
    let step = layout.cell_px + layout.gap_px;
    let x = f32::from(rel.x);
    let y = f32::from(rel.y);
    if !step.is_finite()
        || step <= 0.0
        || !x.is_finite()
        || !y.is_finite()
        || x < 0.0
        || y < 0.0
    {
        return None;
    }
    let col = (x / step).floor() as usize;
    let row = (y / step).floor() as usize;
    if col >= layout.cols || row >= 7 {
        return None;
    }
    let idx = col * 7 + row;
    active_flags
        .get(idx)
        .copied()
        .unwrap_or(false)
        .then_some(idx)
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
        let hovered_idx =
            hover_index_cell(global_id, window).get().filter(|&idx| {
                self.cells
                    .get(idx)
                    .is_some_and(|c| !c.is_future && !c.x_label.is_empty())
            });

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

        let layout = self.layout;
        let active_flags: Vec<bool> = self
            .cells
            .iter()
            .map(|c| !c.is_future && !c.x_label.is_empty())
            .collect();
        wire_discrete_hover(
            global_id,
            prepaint.hitbox.as_ref(),
            window,
            move |pos| {
                heatmap_hit_cell(layout, &active_flags, pos - bounds.origin)
            },
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}
