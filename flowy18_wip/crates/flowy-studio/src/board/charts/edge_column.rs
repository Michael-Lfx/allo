//! GPU-painted cubic Bezier connector column bridging Router and Child Works.

use flowy_ui::ResolvedTheme;
use gpui::{
    App, BorderStyle, Bounds, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, PathBuilder, Pixels, Size, Style, Window,
    point, px, quad, size,
};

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
    selected_index: Option<usize>,
    theme: ResolvedTheme,
    pulse_alpha: f32,
    bead_progress: Option<f32>,
}

impl OrchestrationEdgeColumn {
    #[must_use]
    pub const fn new(
        tones: Vec<EdgeTone>,
        theme: ResolvedTheme,
        pulse_alpha: f32,
    ) -> Self {
        let safe_alpha = if pulse_alpha.is_finite() {
            pulse_alpha.clamp(0.35, 1.0)
        } else {
            0.9
        };
        Self {
            tones,
            selected_index: None,
            theme,
            pulse_alpha: safe_alpha,
            bead_progress: None,
        }
    }

    #[must_use]
    pub const fn selected_index(mut self, index: Option<usize>) -> Self {
        self.selected_index = index;
        self
    }

    #[must_use]
    pub const fn bead_progress(mut self, progress: Option<f32>) -> Self {
        self.bead_progress = progress;
        self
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
                width: px(44.).into(),
                height: gpui::Length::Auto,
            },
            flex_grow: 1.0,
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
            let is_selected = self.selected_index == Some(idx);
            let (base_w, base_color) = match tone {
                EdgeTone::Running => {
                    (2.0_f32, self.theme.viz_blue().opacity(self.pulse_alpha))
                }
                EdgeTone::Decision => {
                    (2.0_f32, self.theme.viz_warn().opacity(self.pulse_alpha))
                }
                EdgeTone::Error => (1.8_f32, self.theme.danger().opacity(0.85)),
                EdgeTone::Calm => (1.3_f32, self.theme.control_border()),
            };
            let (stroke_w, color) = if is_selected {
                let hi = match tone {
                    EdgeTone::Running => self.theme.viz_blue(),
                    EdgeTone::Decision => self.theme.viz_warn(),
                    EdgeTone::Error => self.theme.danger(),
                    EdgeTone::Calm => self.theme.ink(),
                };
                (base_w + 1.0, hi)
            } else {
                (base_w, base_color)
            };

            let p1x = x0 + ctrl_dx;
            let p2x = x1 - ctrl_dx;
            let mut builder = PathBuilder::stroke(px(stroke_w));
            builder.move_to(point(px(x0), px(mid_y)));
            builder.cubic_bezier_to(
                point(px(x1), px(target_y)),
                point(px(p1x), px(mid_y)),
                point(px(p2x), px(target_y)),
            );
            if let Ok(path) = builder.build() {
                window.paint_path(path, Hsla::from(color));
            }

            // Flowing light bead along running Bezier edges (suppressed under
            // MotionPolicy::Reduced because caller passes `None`).
            if matches!(tone, EdgeTone::Running)
                && let Some(raw_t) = self.bead_progress
                && raw_t.is_finite()
            {
                let t = (idx as f32).mul_add(0.17, raw_t).rem_euclid(1.0);
                let mt = 1.0 - t;
                let mt2 = mt * mt;
                let t2 = t * t;
                let bx = (t2 * t).mul_add(
                    x1,
                    (3.0 * mt * t2).mul_add(
                        p2x,
                        (3.0 * mt2 * t).mul_add(p1x, mt2 * mt * x0),
                    ),
                );
                let by = (t2 * t).mul_add(
                    target_y,
                    (3.0 * mt * t2).mul_add(
                        target_y,
                        (3.0 * mt2 * t).mul_add(mid_y, mt2 * mt * mid_y),
                    ),
                );
                let bead_r = 2.6_f32;
                window.paint_quad(quad(
                    Bounds::new(
                        point(px(bx - bead_r), px(by - bead_r)),
                        size(px(bead_r * 2.0), px(bead_r * 2.0)),
                    ),
                    px(bead_r),
                    Hsla::from(self.theme.viz_blue()),
                    px(1.0),
                    Hsla::from(self.theme.card()),
                    BorderStyle::Solid,
                ));
            }
        }
    }
}
