//! Zero-Global GPUI interactive chart primitives for the Progress Board.
//!
//! Every chart takes an explicit [`ResolvedTheme`] snapshot and composes
//! stateless `gpui_kit::base::plot::{scale, shape}` math with window-local
//! `window.insert_hitbox` + `on_mouse_event` + `with_element_state` +
//! `prepaint_as_root`. Never calls `Theme::global(cx)`,
//! `gpui_kit::component::chart::*`, or `gpui_kit::base::plot::hover::track_hover`.

mod bar_chart;
mod donut;
mod edge_column;
mod heatmap;
mod sparkline;

use std::cell::Cell;
#[cfg(any(test, feature = "test-support"))]
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use flowy_ui::{ResolvedTheme, ui_font};
#[cfg(any(test, feature = "test-support"))]
use gpui::ElementId;
use gpui::{
    AnyElement, App, FontWeight, GlobalElementId, Hitbox, MouseExitEvent,
    MouseMoveEvent, Pixels, Point, Rgba, Window, anchored, deferred, div,
    prelude::*, px,
};

#[cfg(test)]
pub use bar_chart::debug_bar_displayed_ratios;
pub use bar_chart::{BarDatum, InteractiveBarChart};
#[cfg(any(test, feature = "test-support"))]
pub use donut::debug_donut_displayed_angles;
pub use donut::{DonutSlice, InteractiveDonut};
pub use edge_column::{EdgeTone, OrchestrationEdgeColumn};
pub use heatmap::{
    HeatmapCell, InteractiveHeatmapGrid, compute_heatmap_layout,
};
#[cfg(test)]
pub use sparkline::sparkline_coords;
pub use sparkline::{InteractiveSparkline, SparkPoint};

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
                .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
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
                        .text_size(theme.caption_size())
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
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

fn hover_index_cell(
    global_id: &GlobalElementId,
    window: &mut Window,
) -> Rc<Cell<Option<usize>>> {
    window.with_element_state(global_id, |prev, _| {
        let cell: Rc<Cell<Option<usize>>> = prev.unwrap_or_default();
        (cell.clone(), cell)
    })
}

fn wire_discrete_hover<F>(
    global_id: Option<&GlobalElementId>,
    hitbox: Option<&Hitbox>,
    window: &mut Window,
    resolve_idx: F,
) where
    F: Fn(Point<Pixels>) -> Option<usize> + 'static,
{
    let (Some(global_id), Some(hitbox)) = (global_id, hitbox) else {
        return;
    };
    let cell = hover_index_cell(global_id, window);
    let view = window.current_view();

    let initial = hitbox
        .is_hovered(window)
        .then(|| resolve_idx(window.mouse_position()))
        .flatten();
    if cell.get() != initial {
        cell.set(initial);
        window.request_animation_frame();
    }

    let move_hitbox = hitbox.clone();
    let move_cell = cell.clone();
    window.on_mouse_event(
        move |event: &MouseMoveEvent, _, window: &mut Window, cx: &mut App| {
            let next = move_hitbox
                .is_hovered(window)
                .then(|| resolve_idx(event.position))
                .flatten();
            if move_cell.get() != next {
                move_cell.set(next);
                cx.notify(view);
            }
        },
    );

    window.on_mouse_event(
        move |_: &MouseExitEvent, _, _window: &mut Window, cx: &mut App| {
            if cell.get().is_some() {
                cell.set(None);
                cx.notify(view);
            }
        },
    );
}

fn morph_progress(started_at: Instant, now: Instant) -> (f32, bool) {
    let elapsed = now.saturating_duration_since(started_at).as_secs_f32();
    let duration = flowy_ui::motion::MODERATE.as_secs_f32().max(1e-4);
    let t = (elapsed / duration).clamp(0.0, 1.0);
    (flowy_ui::motion::out_quint()(t), t >= 1.0)
}

#[inline]
const fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct ChartMorphInspection {
    #[cfg(test)]
    bars: HashMap<ElementId, Vec<f32>>,
    donuts: HashMap<ElementId, (f32, Vec<f32>)>,
}

#[cfg(any(test, feature = "test-support"))]
impl gpui::Global for ChartMorphInspection {}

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
    let pct = if ratio_0_to_1.is_finite() {
        ratio_0_to_1.clamp(0.0, 1.0)
    } else {
        0.0
    };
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
                        .child(flowy_ui::selectable::label(label)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme.caption_size())
                        .line_height(px(16.))
                        .text_color(theme.muted())
                        .child(flowy_ui::selectable::label(trailing)),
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
