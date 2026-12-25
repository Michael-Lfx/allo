//! Interactive slim-ring donut chart with pure-GPU arc-sweep morphing and
//! angular hit-testing.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::Instant;

use flowy_ui::{MotionPolicy, ResolvedTheme, ui_font};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, FontWeight, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId,
    Pixels, Rgba, Size, Style, Window, div, point, prelude::*, px,
};
use gpui_kit::base::plot::shape::{Arc as PlotArc, ArcData, Pie};

#[cfg(any(test, feature = "test-support"))]
use super::ChartMorphInspection;
use super::{
    chart_tooltip_overlay, hover_index_cell, morph_progress,
    wire_discrete_hover,
};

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

/// Zero-Global interactive donut chart built on `gpui_kit::base::plot::shape::{Pie, Arc}`
/// with pure-GPU arc-sweep morphing.
pub struct InteractiveDonut {
    id: ElementId,
    slices: Vec<DonutSlice>,
    diameter: f32,
    thickness: f32,
    fill_ratio: f32,
    center_primary: String,
    center_secondary: String,
    center_roll_epoch: u64,
    theme: ResolvedTheme,
    policy: MotionPolicy,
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
        let safe_diameter = if diameter.is_finite() {
            diameter.max(48.0)
        } else {
            96.0
        };
        let safe_thickness = if thickness.is_finite() {
            thickness.clamp(6.0, 12.0)
        } else {
            8.0
        };
        Self {
            id: id.into(),
            slices,
            diameter: safe_diameter,
            thickness: safe_thickness,
            fill_ratio: 1.0,
            center_primary: center_primary.into(),
            center_secondary: center_secondary.into(),
            center_roll_epoch: 0,
            theme,
            policy: theme.motion_policy(),
        }
    }

    /// Limits total colored sweep to `TAU * ratio` (`0.0..=1.0`) so partial
    /// utilization (e.g., context window usage) exposes the neutral track ring.
    #[must_use]
    pub const fn fill_ratio(mut self, ratio: f32) -> Self {
        self.fill_ratio = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// Animates the center primary value with `counter_roll_reveal` when `epoch > 0`.
    #[must_use]
    pub const fn center_roll_epoch(mut self, epoch: u64) -> Self {
        self.center_roll_epoch = epoch;
        self
    }

    #[must_use]
    pub const fn motion_policy(mut self, policy: MotionPolicy) -> Self {
        self.policy = policy;
        self
    }

    #[cfg(test)]
    #[must_use]
    pub fn debug_sweep_total_angle(&self) -> f32 {
        donut_sweep_pie(self.fill_ratio).map_or(0.0, |pie| {
            pie.arcs(&self.slices)
                .iter()
                .map(|a| (a.end_angle - a.start_angle).max(0.0))
                .sum()
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct DonutMorphSlice {
    key: String,
    source_index: Option<usize>,
    color: Rgba,
    span: f32,
}

fn donut_slice_stem(slice: &DonutSlice) -> &str {
    match slice.label.rsplit_once(" (") {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => slice.label.as_str(),
    }
}

fn build_donut_morph_targets(
    slices: &[DonutSlice],
    fill_ratio: f32,
) -> (f32, Vec<DonutMorphSlice>) {
    let safe_fill = if fill_ratio.is_finite() {
        fill_ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if safe_fill <= 0.0 {
        return (0.0, Vec::new());
    }
    let sum: f32 = slices
        .iter()
        .filter(|s| s.value.is_finite() && s.value > 0.0)
        .map(|s| s.value)
        .sum();
    if sum <= 0.0 {
        return (0.0, Vec::new());
    }
    let total_angle = TAU * safe_fill;
    let mut stem_counts: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::new();
    for (orig_idx, slice) in slices.iter().enumerate() {
        if !slice.value.is_finite() || slice.value <= 0.0 {
            continue;
        }
        let stem = donut_slice_stem(slice);
        let occ = stem_counts.entry(stem).or_insert(0);
        let key = format!("{stem}#{occ}");
        *occ += 1;
        out.push(DonutMorphSlice {
            key,
            source_index: Some(orig_idx),
            color: slice.color,
            span: (slice.value / sum) * total_angle,
        });
    }
    (safe_fill, out)
}

#[derive(Clone, Debug, Default)]
struct DonutMorphState {
    initialized: bool,
    from_slices: Vec<DonutMorphSlice>,
    from_fill_ratio: f32,
    displayed_slices: Vec<DonutMorphSlice>,
    displayed_fill_ratio: f32,
    target_slices: Vec<DonutMorphSlice>,
    target_fill_ratio: f32,
    started_at: Option<Instant>,
    animating: bool,
}

impl DonutMorphState {
    fn step(
        &mut self,
        target_fill: f32,
        target_slices: Vec<DonutMorphSlice>,
        now: Instant,
        reduced: bool,
    ) -> (Vec<DonutMorphSlice>, bool) {
        if !self.initialized {
            self.initialized = true;
            self.from_slices.clone_from(&target_slices);
            self.displayed_slices.clone_from(&target_slices);
            self.target_slices = target_slices;
            self.from_fill_ratio = target_fill;
            self.displayed_fill_ratio = target_fill;
            self.target_fill_ratio = target_fill;
            self.started_at = Some(now);
            self.animating = false;
            return (self.displayed_slices.clone(), false);
        }

        let target_changed = (self.target_fill_ratio - target_fill).abs()
            > 1e-4
            || self.target_slices.len() != target_slices.len()
            || self.target_slices.iter().zip(&target_slices).any(|(a, b)| {
                a.key != b.key
                    || a.color != b.color
                    || (a.span - b.span).abs() > 1e-4
            });

        if target_changed {
            if reduced {
                self.from_slices.clone_from(&target_slices);
                self.displayed_slices.clone_from(&target_slices);
                self.target_slices = target_slices;
                self.from_fill_ratio = target_fill;
                self.displayed_fill_ratio = target_fill;
                self.target_fill_ratio = target_fill;
                self.started_at = Some(now);
                self.animating = false;
                return (self.displayed_slices.clone(), false);
            }
            self.from_slices.clone_from(&self.displayed_slices);
            self.from_fill_ratio = self.displayed_fill_ratio;
            self.target_slices = target_slices;
            self.target_fill_ratio = target_fill;
            self.started_at = Some(now);
            self.animating = true;
        }

        if !self.animating {
            return (self.displayed_slices.clone(), false);
        }
        if reduced {
            self.displayed_slices.clone_from(&self.target_slices);
            self.from_slices.clone_from(&self.target_slices);
            self.displayed_fill_ratio = self.target_fill_ratio;
            self.from_fill_ratio = self.target_fill_ratio;
            self.animating = false;
            return (self.displayed_slices.clone(), false);
        }

        let started = self.started_at.unwrap_or(now);
        let (p, done_time) = morph_progress(started, now);

        let from_by_key: HashMap<&str, f32> = self
            .from_slices
            .iter()
            .map(|s| (s.key.as_str(), s.span))
            .collect();
        let target_pos_by_key: HashMap<&str, usize> = self
            .target_slices
            .iter()
            .enumerate()
            .map(|(i, s)| (s.key.as_str(), i))
            .collect();

        // Merge target slices with any vanishing `from` slices in relative order.
        let mut merged: Vec<(String, Option<usize>, Rgba, f32, f32)> = self
            .target_slices
            .iter()
            .map(|t| {
                let f_span =
                    from_by_key.get(t.key.as_str()).copied().unwrap_or(0.0);
                (t.key.clone(), t.source_index, t.color, f_span, t.span)
            })
            .collect();
        let mut extra_inserted = 0_usize;
        for (f_idx, f) in self.from_slices.iter().enumerate() {
            if target_pos_by_key.contains_key(f.key.as_str()) {
                continue;
            }
            let anchor =
                self.from_slices[f_idx + 1..].iter().find_map(|next| {
                    target_pos_by_key.get(next.key.as_str()).copied()
                });
            let item = (f.key.clone(), None, f.color, f.span, 0.0);
            match anchor {
                Some(t_pos) => {
                    let insert_at = (t_pos + extra_inserted).min(merged.len());
                    merged.insert(insert_at, item);
                    extra_inserted += 1;
                }
                None => merged.push(item),
            }
        }

        let mut cur_slices = Vec::with_capacity(merged.len());
        let mut max_diff = 0.0_f32;
        for (key, source_index, color, f_span, t_span) in merged {
            let span = (t_span - f_span).mul_add(p, f_span);
            max_diff = max_diff.max((t_span - span).abs());
            if span > 1e-4 {
                cur_slices.push(DonutMorphSlice {
                    key,
                    source_index,
                    color,
                    span,
                });
            }
        }
        let cur_fill = (self.target_fill_ratio - self.from_fill_ratio)
            .mul_add(p, self.from_fill_ratio);
        max_diff = max_diff.max((self.target_fill_ratio - cur_fill).abs());

        if done_time || max_diff <= 0.001 {
            self.displayed_slices.clone_from(&self.target_slices);
            self.from_slices.clone_from(&self.target_slices);
            self.displayed_fill_ratio = self.target_fill_ratio;
            self.from_fill_ratio = self.target_fill_ratio;
            self.animating = false;
            (self.displayed_slices.clone(), false)
        } else {
            self.displayed_slices.clone_from(&cur_slices);
            self.displayed_fill_ratio = cur_fill;
            (cur_slices, true)
        }
    }
}

/// Returns the last painted `(fill_ratio, slice_arc_spans)` for test assertions.
#[cfg(any(test, feature = "test-support"))]
pub fn debug_donut_displayed_angles(
    id: impl Into<ElementId>,
    _window: &mut Window,
    cx: &App,
) -> Option<(f32, Vec<f32>)> {
    let key: ElementId = id.into();
    cx.try_global::<ChartMorphInspection>()?
        .donuts
        .get(&key)
        .cloned()
}

fn donut_sweep_pie(fill_ratio: f32) -> Option<Pie<DonutSlice>> {
    if !fill_ratio.is_finite() || fill_ratio <= 0.0 {
        return None;
    }
    let end_angle = TAU * fill_ratio.clamp(0.0, 1.0);
    let pad = 0.015_f32.min(end_angle * 0.1);
    Some(
        Pie::new()
            .value(|s: &DonutSlice| {
                (s.value.is_finite() && s.value > 0.0).then_some(s.value)
            })
            .end_angle(end_angle)
            .pad_angle(pad),
    )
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
        let primary_text = div()
            .text_size(px(primary_size))
            .line_height(px(primary_size + 4.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.theme.ink())
            .child(self.center_primary.clone());
        let primary_node: AnyElement = if self.center_roll_epoch > 0
            && flowy_ui::motion::travel_scale(self.policy) > 0.0
        {
            flowy_ui::motion::counter_roll_reveal(
                (
                    self.id.clone(),
                    gpui::SharedString::from(format!(
                        "roll-{}",
                        self.center_roll_epoch
                    )),
                ),
                self.policy,
                primary_text,
            )
        } else {
            primary_text.into_any_element()
        };
        let mut center_label = div()
            .w(bounds.size.width)
            .h(bounds.size.height)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .font(ui_font())
            .child(primary_node)
            .when(!self.center_secondary.is_empty(), |col| {
                col.child(
                    div()
                        .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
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
        let hovered_slice = if self.fill_ratio > 0.0 {
            hover_index_cell(global_id, window)
                .get()
                .filter(|&idx| idx < self.slices.len())
        } else {
            None
        };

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

        let (target_fill, target_slices) =
            build_donut_morph_targets(&self.slices, self.fill_ratio);
        let morph_state = window.use_keyed_state(
            (self.id.clone(), "donut-morph"),
            cx,
            |_, _| DonutMorphState::default(),
        );
        let reduced = flowy_ui::motion::travel_scale(self.policy) <= 0.0
            || cx.reduce_motion();
        let now = cx.background_executor().now();
        let (displayed_slices, needs_next_frame) = morph_state
            .update(cx, |s, _| {
                s.step(target_fill, target_slices, now, reduced)
            });
        #[cfg(any(test, feature = "test-support"))]
        {
            let disp_fill = morph_state.read(cx).displayed_fill_ratio;
            let spans = displayed_slices.iter().map(|s| s.span).collect();
            cx.default_global::<ChartMorphInspection>()
                .donuts
                .insert(self.id.clone(), (disp_fill, spans));
        }
        if needs_next_frame {
            window.request_animation_frame();
        }

        let total_sweep: f32 = displayed_slices.iter().map(|s| s.span).sum();
        let pad = 0.015_f32.min(total_sweep * 0.1);
        let mut cursor = 0.0_f32;
        for (idx, slice) in displayed_slices.iter().enumerate() {
            let start_angle = cursor;
            let end_angle = cursor + slice.span;
            cursor = end_angle;
            let mut arc =
                ArcData::new(slice, idx, slice.span, start_angle, end_angle);
            arc.pad_angle = pad.min(slice.span * 0.5);
            let is_hovered = slice.source_index.is_some()
                && prepaint.hovered_slice == slice.source_index;
            let shape = if is_hovered {
                PlotArc::new()
                    .inner_radius((inner_r - 1.0).max(2.0))
                    .outer_radius(outer_r + 1.5)
            } else {
                PlotArc::new().inner_radius(inner_r).outer_radius(outer_r)
            };
            let fill_color = if prepaint.hovered_slice.is_some() && !is_hovered
            {
                slice.color.opacity(0.68)
            } else {
                slice.color
            };
            shape.paint(&arc, Hsla::from(fill_color), &bounds, window);
        }

        prepaint.center_label.paint(window, cx);

        let hit_slices = self.slices.clone();
        let hit_fill_ratio = self.fill_ratio;
        let hit_shape = PlotArc::new()
            .inner_radius(inner_r)
            .outer_radius(outer_r + 2.0);
        wire_discrete_hover(
            global_id,
            prepaint.hitbox.as_ref(),
            window,
            move |mouse| {
                let pie = donut_sweep_pie(hit_fill_ratio)?;
                let pt = point(f32::from(mouse.x), f32::from(mouse.y));
                pie.arcs(&hit_slices)
                    .iter()
                    .find(|arc| hit_shape.contains(arc, pt, &bounds))
                    .map(|arc| arc.index)
            },
        );

        if let Some(overlay) = prepaint.tooltip.as_mut() {
            overlay.paint(window, cx);
        }
    }
}
