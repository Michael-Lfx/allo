//! GPU-painted top-down Bezier bus edge layer and semantic lane/stage palette
//! helpers for [`super::TeamCanvasView`].

use flowy_ui as theme;
use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    LayoutId, PathBuilder, Pixels, Rgba, Size, Style, Window, point, px,
};

use super::layout::{
    CanvasPoint, CubicBezierSegment, TeamCanvasCamera, TeamEdgeGeometry,
};
use super::scene::{TeamStageKind, TeamWorkLane};

/// GPU-painted top-down Bezier edge layer rendering only viewport-intersecting
/// curves with zero `window.refresh()` calls inside `paint`.
pub(in crate::team) struct TeamTreeEdgeElement {
    pub(in crate::team) edges: Vec<(TeamEdgeGeometry, bool)>,
    pub(in crate::team) camera: TeamCanvasCamera,
    pub(in crate::team) theme: theme::ResolvedTheme,
}

impl Element for TeamTreeEdgeElement {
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
                width: gpui::relative(1.0).into(),
                height: gpui::relative(1.0).into(),
            },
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
        if self.edges.is_empty() {
            return;
        }
        let origin = CanvasPoint::new(
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
        );
        let mut paint =
            |segments: &[CubicBezierSegment], stroke_w: f32, color: Rgba| {
                let Some(first) = segments.first() else {
                    return;
                };
                let mut builder = PathBuilder::stroke(px(stroke_w));
                let start = self.camera.world_to_screen(first.p0, origin);
                builder.move_to(point(px(start.x), px(start.y)));
                for seg in segments {
                    let c1 = self.camera.world_to_screen(seg.c1, origin);
                    let c2 = self.camera.world_to_screen(seg.c2, origin);
                    let p3 = self.camera.world_to_screen(seg.p3, origin);
                    builder.cubic_bezier_to(
                        point(px(p3.x), px(p3.y)),
                        point(px(c1.x), px(c1.y)),
                        point(px(c2.x), px(c2.y)),
                    );
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, Hsla::from(color));
                }
            };
        // Paint the shared spine once so the last member's lane cannot
        // recolor the whole team. Keep full paths for culling and selection.
        let paired = |edge: &TeamEdgeGeometry| {
            !edge.uses_side_bus && edge.segments.len() == 3
        };
        if let Some((edge, _)) =
            self.edges.iter().rfind(|(edge, _)| paired(edge))
        {
            paint(
                &edge.segments[..1],
                1.5 * self.camera.zoom.clamp(0.75, 1.25),
                self.theme.control_border(),
            );
        }
        self.edges.sort_by_key(|(_, selected)| *selected);
        for (edge, is_selected) in &self.edges {
            let (base_w, base_color) = lane_edge_style(edge.lane, self.theme);
            let stroke_w = if *is_selected {
                (base_w + 0.9) * self.camera.zoom.clamp(0.75, 1.35)
            } else {
                base_w * self.camera.zoom.clamp(0.75, 1.25)
            };
            let color = if *is_selected {
                lane_accent_color(edge.lane, self.theme)
            } else {
                base_color
            };
            let skip = usize::from(!*is_selected && paired(edge));
            paint(&edge.segments[skip..], stroke_w, color);
        }
    }
}

pub(in crate::team) fn lane_card_colors(
    lane: TeamWorkLane,
    t: theme::ResolvedTheme,
) -> (Rgba, Rgba, Rgba) {
    match lane {
        TeamWorkLane::Attention => (
            t.viz_warn_bg(),
            t.viz_warn_ink(),
            t.viz_warn().opacity(0.75),
        ),
        TeamWorkLane::Problem => {
            (t.viz_danger_bg(), t.danger(), t.danger().opacity(0.75))
        }
        TeamWorkLane::Active => (
            t.viz_blue_bg(),
            t.viz_blue_ink(),
            t.viz_blue().opacity(0.75),
        ),
        TeamWorkLane::Idle => (t.soft(), t.muted(), t.control_border()),
        TeamWorkLane::History => (
            t.viz_green_bg(),
            t.viz_green_ink(),
            t.viz_green().opacity(0.55),
        ),
    }
}

pub(in crate::team) fn lane_edge_style(
    lane: TeamWorkLane,
    t: theme::ResolvedTheme,
) -> (f32, Rgba) {
    match lane {
        TeamWorkLane::Attention => (2.0, t.viz_warn().opacity(0.85)),
        TeamWorkLane::Problem => (1.8, t.danger().opacity(0.85)),
        TeamWorkLane::Active => (2.0, t.viz_blue().opacity(0.85)),
        TeamWorkLane::Idle | TeamWorkLane::History => (1.3, t.control_border()),
    }
}

pub(in crate::team) fn lane_accent_color(
    lane: TeamWorkLane,
    t: theme::ResolvedTheme,
) -> Rgba {
    match lane {
        TeamWorkLane::Attention => t.viz_warn(),
        TeamWorkLane::Problem => t.danger(),
        TeamWorkLane::Active => t.viz_blue(),
        TeamWorkLane::Idle | TeamWorkLane::History => t.ink(),
    }
}

pub(in crate::team) fn stage_pill_colors(
    stage: TeamStageKind,
    t: theme::ResolvedTheme,
) -> (Rgba, Rgba) {
    match stage {
        TeamStageKind::Attention => (t.viz_warn_bg(), t.viz_warn_ink()),
        TeamStageKind::Problem => (t.viz_danger_bg(), t.danger()),
        TeamStageKind::Active => (t.viz_blue_bg(), t.viz_blue_ink()),
        TeamStageKind::Done => (t.viz_green_bg(), t.viz_green_ink()),
        TeamStageKind::Unavailable
        | TeamStageKind::Open
        | TeamStageKind::Hidden => (t.soft(), t.muted()),
    }
}
