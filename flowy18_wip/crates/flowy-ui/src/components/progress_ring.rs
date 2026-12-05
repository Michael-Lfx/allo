//! Stateless pure-GPU circular progress gauge built on `gpui_kit::base::plot::shape::Arc`.

use std::f32::consts::TAU;

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, Pixels, Rgba, Size, Style, Window, px,
};
use gpui_kit::base::plot::shape::{Arc as PlotArc, ArcData};

/// Minimal circular progress ring (`diameter` × `diameter`) painting a full
/// track circle plus a clockwise sweep arc from 12 o'clock for `progress` in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressRing {
    diameter: f32,
    thickness: f32,
    progress: f32,
    track_color: Rgba,
    fill_color: Rgba,
}

impl ProgressRing {
    #[must_use]
    pub fn new(
        diameter: f32,
        thickness: f32,
        progress: f32,
        track_color: Rgba,
        fill_color: Rgba,
    ) -> Self {
        let safe_diameter = if diameter.is_finite() {
            diameter.max(8.0)
        } else {
            16.0
        };
        let safe_thickness = if thickness.is_finite() {
            thickness.clamp(1.0, safe_diameter * 0.45)
        } else {
            2.0
        };
        let safe_progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            diameter: safe_diameter,
            thickness: safe_thickness,
            progress: safe_progress,
            track_color,
            fill_color,
        }
    }

    #[must_use]
    pub const fn diameter(self) -> f32 {
        self.diameter
    }

    #[must_use]
    pub const fn thickness(self) -> f32 {
        self.thickness
    }

    #[must_use]
    pub const fn progress(self) -> f32 {
        self.progress
    }
}

impl Element for ProgressRing {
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
            flex_shrink: 0.0,
            size: Size::new(px(self.diameter).into(), px(self.diameter).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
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
        let outer_r = self.diameter.mul_add(0.5, -0.5).max(2.0);
        let inner_r = (outer_r - self.thickness).max(1.0);
        let ring_arc =
            PlotArc::new().inner_radius(inner_r).outer_radius(outer_r);

        if self.progress >= 1.0 {
            let full_arc = ArcData::new(&1.0_f32, 0, 1.0, 0.0, TAU);
            ring_arc.paint(
                &full_arc,
                Hsla::from(self.fill_color),
                &bounds,
                window,
            );
            return;
        }

        let track_arc = ArcData::new(&1.0_f32, 0, 1.0, 0.0, TAU);
        ring_arc.paint(
            &track_arc,
            Hsla::from(self.track_color),
            &bounds,
            window,
        );

        if self.progress > 0.0 {
            let sweep = self.progress * TAU;
            let fill_arc =
                ArcData::new(&self.progress, 0, self.progress, 0.0, sweep);
            ring_arc.paint(
                &fill_arc,
                Hsla::from(self.fill_color),
                &bounds,
                window,
            );
        }
    }
}
