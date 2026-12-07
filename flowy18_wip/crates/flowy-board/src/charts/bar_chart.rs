//! Interactive vertical bar chart with pure-GPU height morphing and tooltip.

use std::time::Instant;

use flowy_ui::{MotionPolicy, ResolvedTheme};
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Element, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, Pixels, Rgba, Size, Style, Window, point, px, quad, size,
};

#[cfg(test)]
use super::ChartMorphInspection;
use super::{
    chart_tooltip_overlay, hover_index_cell, morph_progress,
    sanitize_non_negative, wire_discrete_hover,
};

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

/// Zero-Global interactive vertical bar chart with hover highlight, pure-GPU
/// bar-height morphing, and X/Y tooltip.
pub struct InteractiveBarChart {
    id: ElementId,
    bars: Vec<BarDatum>,
    height: Pixels,
    gap_px: f32,
    show_track: bool,
    theme: ResolvedTheme,
    policy: MotionPolicy,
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
            policy: theme.motion_policy(),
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

    #[cfg(test)]
    #[must_use]
    pub const fn motion_policy(mut self, policy: MotionPolicy) -> Self {
        self.policy = policy;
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
}

#[derive(Clone, Debug, Default)]
struct BarChartMorphState {
    initialized: bool,
    from_ratios: Vec<f32>,
    displayed_ratios: Vec<f32>,
    target_ratios: Vec<f32>,
    started_at: Option<Instant>,
    animating: bool,
}

impl BarChartMorphState {
    fn step(
        &mut self,
        target_ratios: Vec<f32>,
        now: Instant,
        reduced: bool,
    ) -> (Vec<f32>, bool) {
        if !self.initialized {
            self.initialized = true;
            self.from_ratios.clone_from(&target_ratios);
            self.displayed_ratios.clone_from(&target_ratios);
            self.target_ratios = target_ratios;
            self.started_at = Some(now);
            self.animating = false;
            return (self.displayed_ratios.clone(), false);
        }

        let target_changed = self.target_ratios.len() != target_ratios.len()
            || self
                .target_ratios
                .iter()
                .zip(&target_ratios)
                .any(|(a, b)| (a - b).abs() > 1e-4);

        if target_changed {
            if reduced {
                self.from_ratios.clone_from(&target_ratios);
                self.displayed_ratios.clone_from(&target_ratios);
                self.target_ratios = target_ratios;
                self.started_at = Some(now);
                self.animating = false;
                return (self.displayed_ratios.clone(), false);
            }
            let next_from: Vec<f32> = (0..target_ratios.len())
                .map(|idx| {
                    self.displayed_ratios.get(idx).copied().unwrap_or(0.0)
                })
                .collect();
            self.from_ratios = next_from;
            self.target_ratios = target_ratios;
            self.started_at = Some(now);
            self.animating = true;
        }

        if !self.animating {
            return (self.displayed_ratios.clone(), false);
        }
        if reduced {
            self.displayed_ratios.clone_from(&self.target_ratios);
            self.from_ratios.clone_from(&self.target_ratios);
            self.animating = false;
            return (self.displayed_ratios.clone(), false);
        }

        let started = self.started_at.unwrap_or(now);
        let (p, done_time) = morph_progress(started, now);
        let mut cur = Vec::with_capacity(self.target_ratios.len());
        let mut max_diff = 0.0_f32;
        for (idx, &target) in self.target_ratios.iter().enumerate() {
            let from = self.from_ratios.get(idx).copied().unwrap_or(0.0);
            let val = (target - from).mul_add(p, from);
            max_diff = max_diff.max((target - val).abs());
            cur.push(val);
        }
        if done_time || max_diff <= 0.001 {
            self.displayed_ratios.clone_from(&self.target_ratios);
            self.from_ratios.clone_from(&self.target_ratios);
            self.animating = false;
            (self.displayed_ratios.clone(), false)
        } else {
            self.displayed_ratios.clone_from(&cur);
            (cur, true)
        }
    }
}

#[cfg(test)]
pub fn debug_bar_displayed_ratios(
    id: impl Into<ElementId>,
    _window: &mut Window,
    cx: &App,
) -> Option<Vec<f32>> {
    let key: ElementId = id.into();
    cx.try_global::<ChartMorphInspection>()?
        .bars
        .get(&key)
        .cloned()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BarChartLayout {
    slot_w: f32,
    gap_px: f32,
    bar_w: f32,
}

impl BarChartLayout {
    /// Computes responsive bar geometry guaranteed to keep all `count` bars
    /// strictly inside `[0, width]` and 1:1 aligned with [`Self::hit_index`].
    fn compute(count: usize, width: f32, requested_gap: f32) -> Option<Self> {
        if count == 0 || !width.is_finite() || width <= 1.0 {
            return None;
        }
        let n = count as f32;
        let gaps = count.saturating_sub(1) as f32;
        let mut gap_px = requested_gap.max(0.0);
        if gaps > 0.0 && gap_px.mul_add(-gaps, width) / n < 2.0 {
            gap_px = gap_px.min(1.0);
        }
        if gaps > 0.0 && gap_px.mul_add(-gaps, width) / n < 1.5 {
            gap_px = 0.0;
        }
        let slot_w = gap_px.mul_add(-gaps, width) / n;
        if !slot_w.is_finite() || slot_w <= 0.0 {
            return None;
        }
        let bar_w = slot_w.min(28.0);
        Some(Self {
            slot_w,
            gap_px,
            bar_w,
        })
    }

    fn slot_left(self, idx: usize) -> f32 {
        (idx as f32) * (self.slot_w + self.gap_px)
    }

    fn bar_left(self, idx: usize) -> f32 {
        (self.slot_w - self.bar_w).mul_add(0.5, self.slot_left(idx))
    }

    fn bar_center(self, idx: usize) -> f32 {
        self.slot_w.mul_add(0.5, self.slot_left(idx))
    }

    fn hit_index(self, count: usize, rel_x: f32, width: f32) -> Option<usize> {
        if count == 0
            || !rel_x.is_finite()
            || !width.is_finite()
            || rel_x < 0.0
            || rel_x > width
        {
            return None;
        }
        let stride = self.slot_w + self.gap_px;
        if !stride.is_finite() || stride <= 0.0 {
            return None;
        }
        let idx = (rel_x / stride).floor() as usize;
        Some(idx.min(count - 1))
    }
}

fn bar_chart_hit_index(
    count: usize,
    rel_x: f32,
    width: f32,
    requested_gap: f32,
) -> Option<usize> {
    BarChartLayout::compute(count, width, requested_gap)?
        .hit_index(count, rel_x, width)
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
        let w = f32::from(bounds.size.width);
        let hovered_idx = hover_index_cell(global_id, window)
            .get()
            .filter(|&idx| idx < self.bars.len());

        let tooltip = hovered_idx.and_then(|idx| {
            let bar = self.bars.get(idx)?;
            let bar_cx =
                BarChartLayout::compute(self.bars.len(), w, self.gap_px)
                    .map_or_else(
                        || {
                            let count = self.bars.len().max(1) as f32;
                            ((idx as f32) + 0.5) * (w / count)
                        },
                        |layout| layout.bar_center(idx),
                    );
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
        let w = f32::from(bounds.size.width).max(1.0);
        let h = f32::from(bounds.size.height).max(4.0);
        let max_val = self
            .bars
            .iter()
            .map(|b| sanitize_non_negative(b.value))
            .fold(0.0_f32, f32::max)
            .max(1.0);
        let target_ratios: Vec<f32> = self
            .bars
            .iter()
            .map(|bar| {
                let clamped = sanitize_non_negative(bar.value);
                let fill_h = if clamped > 0.0 {
                    ((clamped / max_val) * h).max(4.0).min(h)
                } else if !self.show_track {
                    3.0
                } else {
                    0.0
                };
                (fill_h / h).clamp(0.0, 1.0)
            })
            .collect();

        let morph_state = window.use_keyed_state(
            (self.id.clone(), "bar-morph"),
            cx,
            |_, _| BarChartMorphState::default(),
        );
        let reduced = flowy_ui::motion::travel_scale(self.policy) <= 0.0
            || cx.reduce_motion();
        let now = cx.background_executor().now();
        let (displayed_ratios, needs_next_frame) =
            morph_state.update(cx, |s, _| s.step(target_ratios, now, reduced));
        #[cfg(test)]
        {
            cx.default_global::<ChartMorphInspection>()
                .bars
                .insert(self.id.clone(), displayed_ratios.clone());
        }
        if needs_next_frame {
            window.request_animation_frame();
        }

        let requested_gap = self.gap_px;
        if let Some(layout) = BarChartLayout::compute(count, w, requested_gap) {
            let slot_w = layout.slot_w;
            let bar_w = layout.bar_w;

            for (idx, bar) in self.bars.iter().enumerate() {
                let bx = layout.bar_left(idx);
                let is_hovered = prepaint.hovered_idx == Some(idx);

                if is_hovered {
                    let highlight_pad =
                        ((slot_w - bar_w) * 0.5).clamp(0.0, 4.0);
                    let hx = (bx - highlight_pad).max(0.0);
                    let hw = (highlight_pad.mul_add(2.0, bar_w))
                        .min((w - hx).max(0.0));
                    let col_highlight = self
                        .theme
                        .ink()
                        .opacity(if self.theme.dark { 0.07 } else { 0.045 });
                    window.paint_quad(quad(
                        Bounds::new(
                            point(bounds.origin.x + px(hx), bounds.origin.y),
                            size(px(hw), px(h)),
                        ),
                        px(4.),
                        Hsla::from(col_highlight),
                        px(0.),
                        gpui::transparent_black(),
                        BorderStyle::Solid,
                    ));
                }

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

                let clamped = sanitize_non_negative(bar.value);
                let ratio = displayed_ratios
                    .get(idx)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                let fill_h = (ratio * h).min(h);
                if fill_h > 0.05 {
                    let color = if clamped <= 0.0
                        && !self.show_track
                        && fill_h <= 3.5
                    {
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

        wire_discrete_hover(
            global_id,
            prepaint.hitbox.as_ref(),
            window,
            move |pos| {
                bar_chart_hit_index(
                    count,
                    f32::from(pos.x - bounds.origin.x),
                    w,
                    requested_gap,
                )
            },
        );

        if let (Some(hitbox), Some(on_click)) =
            (prepaint.hitbox.as_ref(), self.on_click.take())
        {
            let hitbox = hitbox.clone();
            window.on_mouse_event(
                move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble()
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    if let Some(idx) =
                        bar_chart_hit_index(count, rel_x, w, requested_gap)
                    {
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

#[cfg(test)]
mod tests {
    use super::{BarChartLayout, bar_chart_hit_index};

    #[test]
    fn high_turn_bar_chart_layout_stays_within_bounds_and_aligns_hit_index() {
        for count in [1_usize, 12, 52, 60, 100, 200] {
            let width = 260.0_f32;
            let layout = BarChartLayout::compute(count, width, 3.0)
                .expect("valid layout");
            let last_right = layout.bar_left(count - 1) + layout.bar_w;
            assert!(
                last_right <= width + 0.05,
                "count={count} overflowed width={width}: last_right={last_right}"
            );
            for idx in 0..count {
                let cx = layout.bar_center(idx);
                assert!(
                    cx >= 0.0 && cx <= width,
                    "count={count} idx={idx} center {cx} out of [0, {width}]"
                );
                assert_eq!(
                    bar_chart_hit_index(count, cx, width, 3.0),
                    Some(idx),
                    "count={count} idx={idx} center {cx} hit mismatch"
                );
            }
        }
        assert_eq!(bar_chart_hit_index(10, -1.0, 260.0, 3.0), None);
        assert_eq!(bar_chart_hit_index(10, 261.0, 260.0, 3.0), None);
        assert_eq!(bar_chart_hit_index(0, 10.0, 260.0, 3.0), None);
    }
}
