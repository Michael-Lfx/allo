//! Native GPUI vector stroke-draw icon engine (`PathBuilder::stroke` + `window.paint_path`).
//!
//! Each [`StrokeGlyph`] defines multi-stroke vector geometry on a `24x24` grid
//! using [`StrokeSegment`] primitives (`MoveTo` / `LineTo` / `CubicTo`). Partial
//! progress in `0.0..=1.0` truncates lines and cubic Bézier curves by arc length
//! using De Casteljau subdivision with per-stroke stagger windows.
//!
//! At rest [`DrawnIcon`] paints the complete glyph (`progress = 1.0`) with zero
//! animation frames. On hover enter under [`MotionPolicy::Full`], it paints a
//! `14%` warm-ink ghost trace underneath while drawing the solid foreground
//! stroke from `0.0 -> 1.0` over [`crate::motion::DRAW_STROKE`] (`280ms`) with
//! [`crate::motion::out_quint`]. An edge-jitter cooldown suppresses retriggers
//! until progress reaches `>= 0.85` and the pointer has been away for at least
//! [`crate::motion::DRAW_ICON_REARM_COOLDOWN`] (`120ms`). Under
//! [`MotionPolicy::Reduced`], it always renders statically at `progress = 1.0`
//! with `0` animation frames.

use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Element, ElementId, Entity, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, LineCap,
    LineJoin, MouseExitEvent, MouseMoveEvent, Path, PathBuilder, PathStyle,
    Pixels, Point, Render, RenderOnce, Size, StrokeOptions, Style, Window,
    point, px,
};

use crate::MotionPolicy;
use crate::motion::{DRAW_ICON_REARM_COOLDOWN, DRAW_STROKE, out_quint};

const STROKE_GLYPH_GRID: f32 = 24.0;
const GHOST_TRACE_OPACITY: f32 = 0.14;
const REARM_MIN_PROGRESS: f32 = 0.85;
const CUBIC_ARC_SAMPLES: usize = 16;

/// One drawing command in a `24x24` [`StrokePath`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StrokeSegment {
    /// Start a new subpath at `[x, y]` on the `24x24` grid.
    MoveTo([f32; 2]),
    /// Straight line segment to `[x, y]`.
    LineTo([f32; 2]),
    /// Cubic Bézier curve with two control points and end point.
    CubicTo {
        ctrl1: [f32; 2],
        ctrl2: [f32; 2],
        to: [f32; 2],
    },
}

/// One stroke subpath paired with its normalized stagger window `[start, end]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokePath {
    pub segments: &'static [StrokeSegment],
    /// Normalized overall progress (`0.0..1.0`) when this stroke starts drawing.
    pub start: f32,
    /// Normalized overall progress (`start..=1.0`) when this stroke finishes.
    pub end: f32,
}

impl StrokePath {
    fn local_progress(&self, overall_progress: f32) -> f32 {
        if !overall_progress.is_finite()
            || !self.start.is_finite()
            || !self.end.is_finite()
            || self.start >= self.end
        {
            return 0.0;
        }
        let p = overall_progress.clamp(0.0, 1.0);
        let span = (self.end - self.start).max(1e-5);
        ((p - self.start) / span).clamp(0.0, 1.0)
    }

    fn arc_length(&self) -> f32 {
        let mut cursor = [0.0_f32, 0.0_f32];
        let mut has_cursor = false;
        let mut total = 0.0_f32;
        for segment in self.segments {
            match *segment {
                StrokeSegment::MoveTo(pt) => {
                    cursor = pt;
                    has_cursor = true;
                }
                StrokeSegment::LineTo(to) if has_cursor => {
                    total += point_distance(cursor, to);
                    cursor = to;
                }
                StrokeSegment::CubicTo { ctrl1, ctrl2, to } if has_cursor => {
                    let table = cubic_arc_table(cursor, ctrl1, ctrl2, to);
                    total += table[CUBIC_ARC_SAMPLES];
                    cursor = to;
                }
                StrokeSegment::LineTo(_) | StrokeSegment::CubicTo { .. } => {}
            }
        }
        total
    }
}

/// Composer menu and popover vector glyphs defined on a `24x24` coordinate grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StrokeGlyph {
    Sparkles,
    Paperclip,
    FolderOpen,
    Plug,
    ShieldCheck,
    Link2,
    FileText,
    Table,
    MessageSquare,
    Check,
    Sliders,
}

const SPARKLES_MAIN: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([12.0, 2.5]),
    StrokeSegment::CubicTo {
        ctrl1: [12.8, 8.2],
        ctrl2: [14.8, 10.2],
        to: [20.5, 11.5],
    },
    StrokeSegment::CubicTo {
        ctrl1: [14.8, 12.8],
        ctrl2: [12.8, 14.8],
        to: [12.0, 20.5],
    },
    StrokeSegment::CubicTo {
        ctrl1: [11.2, 14.8],
        ctrl2: [9.2, 12.8],
        to: [3.5, 11.5],
    },
    StrokeSegment::CubicTo {
        ctrl1: [9.2, 10.2],
        ctrl2: [11.2, 8.2],
        to: [12.0, 2.5],
    },
];
const SPARKLES_CROSS_V: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([19.5, 2.5]),
    StrokeSegment::LineTo([19.5, 6.5]),
];
const SPARKLES_CROSS_H: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([17.5, 4.5]),
    StrokeSegment::LineTo([21.5, 4.5]),
];
const SPARKLES_DOT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([4.5, 17.6]),
    StrokeSegment::CubicTo {
        ctrl1: [5.4, 17.6],
        ctrl2: [6.1, 18.3],
        to: [6.1, 19.2],
    },
    StrokeSegment::CubicTo {
        ctrl1: [6.1, 20.1],
        ctrl2: [5.4, 20.8],
        to: [4.5, 20.8],
    },
    StrokeSegment::CubicTo {
        ctrl1: [3.6, 20.8],
        ctrl2: [2.9, 20.1],
        to: [2.9, 19.2],
    },
    StrokeSegment::CubicTo {
        ctrl1: [2.9, 18.3],
        ctrl2: [3.6, 17.6],
        to: [4.5, 17.6],
    },
];
const SPARKLES_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: SPARKLES_MAIN,
        start: 0.0,
        end: 0.72,
    },
    StrokePath {
        segments: SPARKLES_CROSS_V,
        start: 0.62,
        end: 0.84,
    },
    StrokePath {
        segments: SPARKLES_CROSS_H,
        start: 0.70,
        end: 0.90,
    },
    StrokePath {
        segments: SPARKLES_DOT,
        start: 0.78,
        end: 1.0,
    },
];

const PAPERCLIP_LOOP: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([20.6, 11.1]),
    StrokeSegment::LineTo([11.8, 19.9]),
    StrokeSegment::CubicTo {
        ctrl1: [9.7, 22.0],
        ctrl2: [6.3, 22.0],
        to: [4.2, 19.9],
    },
    StrokeSegment::CubicTo {
        ctrl1: [2.1, 17.8],
        ctrl2: [2.1, 14.4],
        to: [4.2, 12.3],
    },
    StrokeSegment::LineTo([13.2, 3.3]),
    StrokeSegment::CubicTo {
        ctrl1: [14.7, 1.8],
        ctrl2: [17.1, 1.8],
        to: [18.6, 3.3],
    },
    StrokeSegment::CubicTo {
        ctrl1: [20.1, 4.8],
        ctrl2: [20.1, 7.2],
        to: [18.6, 8.7],
    },
    StrokeSegment::LineTo([9.8, 17.5]),
    StrokeSegment::CubicTo {
        ctrl1: [9.0, 18.3],
        ctrl2: [7.7, 18.3],
        to: [6.9, 17.5],
    },
    StrokeSegment::CubicTo {
        ctrl1: [6.1, 16.7],
        ctrl2: [6.1, 15.4],
        to: [6.9, 14.6],
    },
    StrokeSegment::LineTo([15.2, 6.3]),
];
const PAPERCLIP_STROKES: &[StrokePath] = &[StrokePath {
    segments: PAPERCLIP_LOOP,
    start: 0.0,
    end: 1.0,
}];

const FOLDER_OPEN_BODY: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([20.0, 10.0]),
    StrokeSegment::LineTo([20.0, 8.0]),
    StrokeSegment::CubicTo {
        ctrl1: [20.0, 6.9],
        ctrl2: [19.1, 6.0],
        to: [18.0, 6.0],
    },
    StrokeSegment::LineTo([12.1, 6.0]),
    StrokeSegment::CubicTo {
        ctrl1: [11.4, 6.0],
        ctrl2: [10.8, 5.6],
        to: [10.4, 5.1],
    },
    StrokeSegment::LineTo([9.6, 3.9]),
    StrokeSegment::CubicTo {
        ctrl1: [9.2, 3.3],
        ctrl2: [8.6, 3.0],
        to: [7.9, 3.0],
    },
    StrokeSegment::LineTo([4.0, 3.0]),
    StrokeSegment::CubicTo {
        ctrl1: [2.9, 3.0],
        ctrl2: [2.0, 3.9],
        to: [2.0, 5.0],
    },
    StrokeSegment::LineTo([2.0, 18.0]),
    StrokeSegment::CubicTo {
        ctrl1: [2.0, 19.1],
        ctrl2: [2.9, 20.0],
        to: [4.0, 20.0],
    },
    StrokeSegment::LineTo([18.4, 20.0]),
];
const FOLDER_OPEN_FLAP: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([3.2, 19.6]),
    StrokeSegment::LineTo([6.2, 12.1]),
    StrokeSegment::CubicTo {
        ctrl1: [6.8, 10.8],
        ctrl2: [7.9, 10.0],
        to: [9.2, 10.0],
    },
    StrokeSegment::LineTo([20.0, 10.0]),
    StrokeSegment::CubicTo {
        ctrl1: [21.3, 10.0],
        ctrl2: [22.2, 11.2],
        to: [21.9, 12.5],
    },
    StrokeSegment::LineTo([20.4, 18.5]),
    StrokeSegment::CubicTo {
        ctrl1: [20.1, 19.4],
        ctrl2: [19.3, 20.0],
        to: [18.4, 20.0],
    },
];
const FOLDER_OPEN_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: FOLDER_OPEN_BODY,
        start: 0.0,
        end: 0.62,
    },
    StrokePath {
        segments: FOLDER_OPEN_FLAP,
        start: 0.48,
        end: 1.0,
    },
];

const PLUG_BODY: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([6.0, 8.0]),
    StrokeSegment::LineTo([18.0, 8.0]),
    StrokeSegment::LineTo([18.0, 13.0]),
    StrokeSegment::CubicTo {
        ctrl1: [18.0, 15.2],
        ctrl2: [16.2, 17.0],
        to: [14.0, 17.0],
    },
    StrokeSegment::LineTo([10.0, 17.0]),
    StrokeSegment::CubicTo {
        ctrl1: [7.8, 17.0],
        ctrl2: [6.0, 15.2],
        to: [6.0, 13.0],
    },
    StrokeSegment::LineTo([6.0, 8.0]),
];
const PLUG_CORD: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([12.0, 17.0]),
    StrokeSegment::LineTo([12.0, 21.5]),
];
const PLUG_PRONG_LEFT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([9.0, 8.0]),
    StrokeSegment::LineTo([9.0, 2.5]),
];
const PLUG_PRONG_RIGHT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([15.0, 8.0]),
    StrokeSegment::LineTo([15.0, 2.5]),
];
const PLUG_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: PLUG_BODY,
        start: 0.0,
        end: 0.60,
    },
    StrokePath {
        segments: PLUG_CORD,
        start: 0.50,
        end: 0.78,
    },
    StrokePath {
        segments: PLUG_PRONG_LEFT,
        start: 0.66,
        end: 0.88,
    },
    StrokePath {
        segments: PLUG_PRONG_RIGHT,
        start: 0.74,
        end: 1.0,
    },
];

const SHIELD_OUTLINE: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([12.0, 2.5]),
    StrokeSegment::CubicTo {
        ctrl1: [14.8, 4.3],
        ctrl2: [17.6, 5.1],
        to: [20.0, 5.4],
    },
    StrokeSegment::LineTo([20.0, 11.2]),
    StrokeSegment::CubicTo {
        ctrl1: [20.0, 16.4],
        ctrl2: [16.5, 19.8],
        to: [12.0, 21.5],
    },
    StrokeSegment::CubicTo {
        ctrl1: [7.5, 19.8],
        ctrl2: [4.0, 16.4],
        to: [4.0, 11.2],
    },
    StrokeSegment::LineTo([4.0, 5.4]),
    StrokeSegment::CubicTo {
        ctrl1: [6.4, 5.1],
        ctrl2: [9.2, 4.3],
        to: [12.0, 2.5],
    },
];
const SHIELD_CHECKMARK: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([8.8, 12.2]),
    StrokeSegment::LineTo([11.0, 14.4]),
    StrokeSegment::LineTo([15.6, 9.6]),
];
const SHIELD_CHECK_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: SHIELD_OUTLINE,
        start: 0.0,
        end: 0.68,
    },
    StrokePath {
        segments: SHIELD_CHECKMARK,
        start: 0.56,
        end: 1.0,
    },
];

const LINK2_LEFT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([9.0, 7.0]),
    StrokeSegment::LineTo([7.0, 7.0]),
    StrokeSegment::CubicTo {
        ctrl1: [4.2, 7.0],
        ctrl2: [2.0, 9.2],
        to: [2.0, 12.0],
    },
    StrokeSegment::CubicTo {
        ctrl1: [2.0, 14.8],
        ctrl2: [4.2, 17.0],
        to: [7.0, 17.0],
    },
    StrokeSegment::LineTo([9.0, 17.0]),
];
const LINK2_RIGHT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([15.0, 7.0]),
    StrokeSegment::LineTo([17.0, 7.0]),
    StrokeSegment::CubicTo {
        ctrl1: [19.8, 7.0],
        ctrl2: [22.0, 9.2],
        to: [22.0, 12.0],
    },
    StrokeSegment::CubicTo {
        ctrl1: [22.0, 14.8],
        ctrl2: [19.8, 17.0],
        to: [17.0, 17.0],
    },
    StrokeSegment::LineTo([15.0, 17.0]),
];
const LINK2_BRIDGE: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([8.0, 12.0]),
    StrokeSegment::LineTo([16.0, 12.0]),
];
const LINK2_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: LINK2_LEFT,
        start: 0.0,
        end: 0.45,
    },
    StrokePath {
        segments: LINK2_RIGHT,
        start: 0.35,
        end: 0.80,
    },
    StrokePath {
        segments: LINK2_BRIDGE,
        start: 0.70,
        end: 1.0,
    },
];

const FILE_TEXT_BODY: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([14.0, 2.5]),
    StrokeSegment::LineTo([6.0, 2.5]),
    StrokeSegment::CubicTo {
        ctrl1: [4.9, 2.5],
        ctrl2: [4.0, 3.4],
        to: [4.0, 4.5],
    },
    StrokeSegment::LineTo([4.0, 19.5]),
    StrokeSegment::CubicTo {
        ctrl1: [4.0, 20.6],
        ctrl2: [4.9, 21.5],
        to: [6.0, 21.5],
    },
    StrokeSegment::LineTo([18.0, 21.5]),
    StrokeSegment::CubicTo {
        ctrl1: [19.1, 21.5],
        ctrl2: [20.0, 20.6],
        to: [20.0, 19.5],
    },
    StrokeSegment::LineTo([20.0, 8.5]),
    StrokeSegment::LineTo([14.0, 2.5]),
];
const FILE_TEXT_FOLD: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([14.0, 2.5]),
    StrokeSegment::LineTo([14.0, 8.5]),
    StrokeSegment::LineTo([20.0, 8.5]),
];
const FILE_TEXT_LINE1: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([8.0, 13.0]),
    StrokeSegment::LineTo([16.0, 13.0]),
];
const FILE_TEXT_LINE2: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([8.0, 17.0]),
    StrokeSegment::LineTo([16.0, 17.0]),
];
const FILE_TEXT_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: FILE_TEXT_BODY,
        start: 0.0,
        end: 0.56,
    },
    StrokePath {
        segments: FILE_TEXT_FOLD,
        start: 0.46,
        end: 0.72,
    },
    StrokePath {
        segments: FILE_TEXT_LINE1,
        start: 0.64,
        end: 0.84,
    },
    StrokePath {
        segments: FILE_TEXT_LINE2,
        start: 0.76,
        end: 1.0,
    },
];

const TABLE_FRAME: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([3.0, 5.0]),
    StrokeSegment::LineTo([21.0, 5.0]),
    StrokeSegment::LineTo([21.0, 19.0]),
    StrokeSegment::LineTo([3.0, 19.0]),
    StrokeSegment::LineTo([3.0, 5.0]),
];
const TABLE_ROW1: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([3.0, 10.0]),
    StrokeSegment::LineTo([21.0, 10.0]),
];
const TABLE_ROW2: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([3.0, 14.5]),
    StrokeSegment::LineTo([21.0, 14.5]),
];
const TABLE_COL: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([9.0, 5.0]),
    StrokeSegment::LineTo([9.0, 19.0]),
];
const TABLE_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: TABLE_FRAME,
        start: 0.0,
        end: 0.55,
    },
    StrokePath {
        segments: TABLE_ROW1,
        start: 0.48,
        end: 0.75,
    },
    StrokePath {
        segments: TABLE_ROW2,
        start: 0.64,
        end: 0.88,
    },
    StrokePath {
        segments: TABLE_COL,
        start: 0.74,
        end: 1.0,
    },
];

const MESSAGE_SQUARE_BUBBLE: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([21.0, 15.0]),
    StrokeSegment::CubicTo {
        ctrl1: [21.0, 16.1],
        ctrl2: [20.1, 17.0],
        to: [19.0, 17.0],
    },
    StrokeSegment::LineTo([7.0, 17.0]),
    StrokeSegment::LineTo([3.0, 21.0]),
    StrokeSegment::LineTo([3.0, 5.0]),
    StrokeSegment::CubicTo {
        ctrl1: [3.0, 3.9],
        ctrl2: [3.9, 3.0],
        to: [5.0, 3.0],
    },
    StrokeSegment::LineTo([19.0, 3.0]),
    StrokeSegment::CubicTo {
        ctrl1: [20.1, 3.0],
        ctrl2: [21.0, 3.9],
        to: [21.0, 5.0],
    },
    StrokeSegment::LineTo([21.0, 15.0]),
];
const MESSAGE_SQUARE_STROKES: &[StrokePath] = &[StrokePath {
    segments: MESSAGE_SQUARE_BUBBLE,
    start: 0.0,
    end: 1.0,
}];

const CHECK_MARK: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([4.5, 12.5]),
    StrokeSegment::LineTo([9.5, 17.5]),
    StrokeSegment::LineTo([19.5, 6.5]),
];
const CHECK_STROKES: &[StrokePath] = &[StrokePath {
    segments: CHECK_MARK,
    start: 0.0,
    end: 1.0,
}];

const SLIDERS_TOP: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([4.0, 6.0]),
    StrokeSegment::LineTo([20.0, 6.0]),
];
const SLIDERS_MID: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([4.0, 12.0]),
    StrokeSegment::LineTo([20.0, 12.0]),
];
const SLIDERS_BOT: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([4.0, 18.0]),
    StrokeSegment::LineTo([20.0, 18.0]),
];
const SLIDERS_KNOB1: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([14.0, 3.5]),
    StrokeSegment::LineTo([14.0, 8.5]),
];
const SLIDERS_KNOB2: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([9.0, 9.5]),
    StrokeSegment::LineTo([9.0, 14.5]),
];
const SLIDERS_KNOB3: &[StrokeSegment] = &[
    StrokeSegment::MoveTo([15.0, 15.5]),
    StrokeSegment::LineTo([15.0, 20.5]),
];
const SLIDERS_STROKES: &[StrokePath] = &[
    StrokePath {
        segments: SLIDERS_TOP,
        start: 0.0,
        end: 0.40,
    },
    StrokePath {
        segments: SLIDERS_MID,
        start: 0.15,
        end: 0.55,
    },
    StrokePath {
        segments: SLIDERS_BOT,
        start: 0.30,
        end: 0.70,
    },
    StrokePath {
        segments: SLIDERS_KNOB1,
        start: 0.55,
        end: 0.75,
    },
    StrokePath {
        segments: SLIDERS_KNOB2,
        start: 0.68,
        end: 0.88,
    },
    StrokePath {
        segments: SLIDERS_KNOB3,
        start: 0.80,
        end: 1.0,
    },
];

impl StrokeGlyph {
    /// All glyphs shipped in the composer menu icon set.
    pub const ALL: [Self; 11] = [
        Self::Sparkles,
        Self::Paperclip,
        Self::FolderOpen,
        Self::Plug,
        Self::ShieldCheck,
        Self::Link2,
        Self::FileText,
        Self::Table,
        Self::MessageSquare,
        Self::Check,
        Self::Sliders,
    ];

    /// Ordered stroke definitions for this glyph on the `24x24` grid.
    #[must_use]
    pub const fn strokes(self) -> &'static [StrokePath] {
        match self {
            Self::Sparkles => SPARKLES_STROKES,
            Self::Paperclip => PAPERCLIP_STROKES,
            Self::FolderOpen => FOLDER_OPEN_STROKES,
            Self::Plug => PLUG_STROKES,
            Self::ShieldCheck => SHIELD_CHECK_STROKES,
            Self::Link2 => LINK2_STROKES,
            Self::FileText => FILE_TEXT_STROKES,
            Self::Table => TABLE_STROKES,
            Self::MessageSquare => MESSAGE_SQUARE_STROKES,
            Self::Check => CHECK_STROKES,
            Self::Sliders => SLIDERS_STROKES,
        }
    }

    /// Builds a GPUI [`Path`] stroked at `stroke_width` inside `bounds`
    /// truncated to normalized `progress` (`0.0..=1.0`).
    ///
    /// Returns `None` when any numeric input is non-finite (`NaN`/`Inf`),
    /// `progress <= 0.0`, `bounds` or `stroke_width` is non-positive, or no
    /// drawable segments are emitted.
    #[must_use]
    pub fn build_path(
        self,
        bounds: Bounds<Pixels>,
        stroke_width: Pixels,
        progress: f32,
    ) -> Option<Path> {
        let origin_x = f32::from(bounds.origin.x);
        let origin_y = f32::from(bounds.origin.y);
        let width_px = f32::from(bounds.size.width);
        let height_px = f32::from(bounds.size.height);
        let stroke_px = f32::from(stroke_width);
        if !progress.is_finite()
            || !origin_x.is_finite()
            || !origin_y.is_finite()
            || !width_px.is_finite()
            || !height_px.is_finite()
            || !stroke_px.is_finite()
            || progress <= 0.0
            || width_px <= 0.0
            || height_px <= 0.0
            || stroke_px <= 0.0
        {
            return None;
        }
        let clamped = progress.clamp(0.0, 1.0);

        let scale_x = width_px / STROKE_GLYPH_GRID;
        let scale_y = height_px / STROKE_GLYPH_GRID;
        let origin = bounds.origin;
        let to_window = |pt: [f32; 2]| -> Point<Pixels> {
            point(
                origin.x + px(pt[0] * scale_x),
                origin.y + px(pt[1] * scale_y),
            )
        };

        let mut builder = PathBuilder::stroke(stroke_width).with_style(
            PathStyle::Stroke(StrokeOptions {
                line_width: stroke_px,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..StrokeOptions::default()
            }),
        );
        let mut emitted = false;

        for stroke in self.strokes() {
            let local = stroke.local_progress(clamped);
            if local <= 0.0 {
                continue;
            }
            if append_truncated_stroke(stroke, local, &to_window, &mut builder)
            {
                emitted = true;
            }
        }

        emitted.then(|| builder.build().ok()).flatten()
    }
}

fn append_truncated_stroke(
    stroke: &StrokePath,
    local_progress: f32,
    to_window: &impl Fn([f32; 2]) -> Point<Pixels>,
    builder: &mut PathBuilder,
) -> bool {
    if !local_progress.is_finite() || local_progress <= 0.0 {
        return false;
    }

    if local_progress >= 1.0 {
        let mut drew = false;
        let mut cursor = [0.0_f32, 0.0_f32];
        let mut has_cursor = false;
        for segment in stroke.segments {
            match *segment {
                StrokeSegment::MoveTo(pt) => {
                    builder.move_to(to_window(pt));
                    cursor = pt;
                    has_cursor = true;
                }
                StrokeSegment::LineTo(to) if has_cursor => {
                    if point_distance(cursor, to) <= 1e-6 {
                        cursor = to;
                        continue;
                    }
                    builder.line_to(to_window(to));
                    cursor = to;
                    drew = true;
                }
                StrokeSegment::CubicTo { ctrl1, ctrl2, to } if has_cursor => {
                    if point_distance(cursor, ctrl1) <= 1e-6
                        && point_distance(cursor, ctrl2) <= 1e-6
                        && point_distance(cursor, to) <= 1e-6
                    {
                        cursor = to;
                        continue;
                    }
                    builder.cubic_bezier_to(
                        to_window(to),
                        to_window(ctrl1),
                        to_window(ctrl2),
                    );
                    cursor = to;
                    drew = true;
                }
                StrokeSegment::LineTo(_) | StrokeSegment::CubicTo { .. } => {}
            }
        }
        return drew;
    }

    let total_len = stroke.arc_length();
    if !total_len.is_finite() || total_len <= 1e-5 {
        return false;
    }
    let target_len = total_len * local_progress;
    if !target_len.is_finite() || target_len <= 1e-6 {
        return false;
    }
    let mut accumulated = 0.0_f32;
    let mut cursor = [0.0_f32, 0.0_f32];
    let mut has_cursor = false;
    let mut drew = false;

    for segment in stroke.segments {
        match *segment {
            StrokeSegment::MoveTo(pt) => {
                builder.move_to(to_window(pt));
                cursor = pt;
                has_cursor = true;
            }
            StrokeSegment::LineTo(to) if has_cursor => {
                let seg_len = point_distance(cursor, to);
                if !seg_len.is_finite() || seg_len <= 1e-6 {
                    cursor = to;
                    continue;
                }
                if accumulated + seg_len <= target_len {
                    builder.line_to(to_window(to));
                    accumulated += seg_len;
                    cursor = to;
                    drew = true;
                    if target_len - accumulated <= 1e-6 {
                        return true;
                    }
                } else {
                    let remaining = target_len - accumulated;
                    if !remaining.is_finite() || remaining <= 1e-6 {
                        return drew;
                    }
                    let frac = (remaining / seg_len).clamp(0.0, 1.0);
                    let partial = lerp_point(cursor, to, frac);
                    builder.line_to(to_window(partial));
                    return true;
                }
            }
            StrokeSegment::CubicTo { ctrl1, ctrl2, to } if has_cursor => {
                let table = cubic_arc_table(cursor, ctrl1, ctrl2, to);
                let seg_len = table[CUBIC_ARC_SAMPLES];
                if !seg_len.is_finite() || seg_len <= 1e-6 {
                    cursor = to;
                    continue;
                }
                if accumulated + seg_len <= target_len {
                    builder.cubic_bezier_to(
                        to_window(to),
                        to_window(ctrl1),
                        to_window(ctrl2),
                    );
                    accumulated += seg_len;
                    cursor = to;
                    drew = true;
                    if target_len - accumulated <= 1e-6 {
                        return true;
                    }
                } else {
                    let remaining = target_len - accumulated;
                    if !remaining.is_finite() || remaining <= 1e-6 {
                        return drew;
                    }
                    let t = invert_cubic_arc_length(&table, remaining);
                    let (sub_c1, sub_c2, sub_end) =
                        de_casteljau_prefix(cursor, ctrl1, ctrl2, to, t);
                    builder.cubic_bezier_to(
                        to_window(sub_end),
                        to_window(sub_c1),
                        to_window(sub_c2),
                    );
                    return true;
                }
            }
            StrokeSegment::LineTo(_) | StrokeSegment::CubicTo { .. } => {}
        }
    }

    drew
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    (b - a).mul_add(t, a)
}

#[inline]
fn lerp_point(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [lerp_f32(a[0], b[0], t), lerp_f32(a[1], b[1], t)]
}

#[inline]
fn point_distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// Evaluates the exact De Casteljau prefix sub-curve `[0, t]` of a cubic Bézier
/// curve, returning `(ctrl1, ctrl2, end)`.
fn de_casteljau_prefix(
    p0: [f32; 2],
    p1: [f32; 2],
    p2: [f32; 2],
    p3: [f32; 2],
    t: f32,
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let q0 = lerp_point(p0, p1, t);
    let q1 = lerp_point(p1, p2, t);
    let q2 = lerp_point(p2, p3, t);
    let r0 = lerp_point(q0, q1, t);
    let r1 = lerp_point(q1, q2, t);
    let s0 = lerp_point(r0, r1, t);
    (q0, r0, s0)
}

fn eval_cubic(
    p0: [f32; 2],
    p1: [f32; 2],
    p2: [f32; 2],
    p3: [f32; 2],
    t: f32,
) -> [f32; 2] {
    de_casteljau_prefix(p0, p1, p2, p3, t).2
}

fn cubic_arc_table(
    p0: [f32; 2],
    p1: [f32; 2],
    p2: [f32; 2],
    p3: [f32; 2],
) -> [f32; CUBIC_ARC_SAMPLES + 1] {
    let mut table = [0.0_f32; CUBIC_ARC_SAMPLES + 1];
    let mut prev = p0;
    let inv = 1.0 / (CUBIC_ARC_SAMPLES as f32);
    for step in 1..=CUBIC_ARC_SAMPLES {
        let cur = eval_cubic(p0, p1, p2, p3, step as f32 * inv);
        table[step] = table[step - 1] + point_distance(prev, cur);
        prev = cur;
    }
    table
}

fn invert_cubic_arc_length(
    table: &[f32; CUBIC_ARC_SAMPLES + 1],
    target_len: f32,
) -> f32 {
    let total = table[CUBIC_ARC_SAMPLES];
    if !total.is_finite()
        || !target_len.is_finite()
        || total <= 1e-6
        || target_len <= 0.0
    {
        return 0.0;
    }
    if target_len >= total {
        return 1.0;
    }
    let inv = 1.0 / (CUBIC_ARC_SAMPLES as f32);
    for step in 1..=CUBIC_ARC_SAMPLES {
        if table[step] >= target_len {
            let low = table[step - 1];
            let span = (table[step] - low).max(1e-6);
            let frac = ((target_len - low) / span).clamp(0.0, 1.0);
            return ((step - 1) as f32 + frac) * inv;
        }
    }
    1.0
}

/// Snapshot sampled from [`DrawnIconClock`] for one paint pass.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DrawnIconSample {
    /// Eased stroke draw progress in `0.0..=1.0`.
    progress: f32,
    /// Whether the `14%` warm-ink ghost trace should paint behind the stroke.
    show_ghost: bool,
    /// Whether another animation frame is required.
    animating: bool,
}

/// Pure, clock-driven hover and cooldown state machine for [`DrawnIcon`].
#[derive(Clone, Copy, Debug, Default)]
struct DrawnIconClock {
    hovered: bool,
    anim_start: Option<Instant>,
    last_leave: Option<Instant>,
    has_played: bool,
}

impl DrawnIconClock {
    /// Returns the eased progress at `now` (`1.0` when resting).
    fn current_progress(&self, now: Instant) -> f32 {
        let Some(start) = self.anim_start else {
            return 1.0;
        };
        let duration_secs = DRAW_STROKE.as_secs_f32();
        if duration_secs <= 0.0 {
            return 1.0;
        }
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        let raw = (elapsed / duration_secs).clamp(0.0, 1.0);
        out_quint()(raw)
    }

    /// Updates pointer presence and returns `true` when a fresh stroke-draw
    /// animation actually started (requiring a leaf redraw).
    fn set_hovered(
        &mut self,
        hovered: bool,
        now: Instant,
        policy: MotionPolicy,
    ) -> bool {
        if self.hovered == hovered {
            return false;
        }
        self.hovered = hovered;
        if !hovered {
            self.last_leave = Some(now);
            return false;
        }
        if policy == MotionPolicy::Reduced {
            self.anim_start = None;
            return false;
        }

        let current = self.current_progress(now);
        let leave_elapsed = self.last_leave.map_or(Duration::MAX, |left_at| {
            now.saturating_duration_since(left_at)
        });
        let cooled_down = !self.has_played
            || (current >= REARM_MIN_PROGRESS
                && leave_elapsed >= DRAW_ICON_REARM_COOLDOWN);
        if cooled_down {
            self.anim_start = Some(now);
            self.has_played = true;
            true
        } else {
            false
        }
    }

    /// Samples current draw state and clears the active timer once complete.
    fn sample(
        &mut self,
        now: Instant,
        policy: MotionPolicy,
    ) -> DrawnIconSample {
        if policy == MotionPolicy::Reduced {
            self.anim_start = None;
            return DrawnIconSample {
                progress: 1.0,
                show_ghost: false,
                animating: false,
            };
        }

        let Some(start) = self.anim_start else {
            return DrawnIconSample {
                progress: 1.0,
                show_ghost: false,
                animating: false,
            };
        };

        let elapsed = now.saturating_duration_since(start);
        if elapsed >= DRAW_STROKE {
            self.anim_start = None;
            return DrawnIconSample {
                progress: 1.0,
                show_ghost: false,
                animating: false,
            };
        }

        let raw =
            (elapsed.as_secs_f32() / DRAW_STROKE.as_secs_f32()).clamp(0.0, 1.0);
        let progress = out_quint()(raw);
        DrawnIconSample {
            progress,
            show_ghost: true,
            animating: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DrawnIconProps {
    glyph: StrokeGlyph,
    size: Pixels,
    stroke_width: Option<Pixels>,
    color: Option<Hsla>,
    policy: MotionPolicy,
    external_hover_controlled: bool,
}

impl DrawnIconProps {
    fn resolved_size(self) -> Pixels {
        let size_px = f32::from(self.size);
        if size_px.is_finite() && size_px > 0.0 {
            self.size
        } else {
            px(0.0)
        }
    }

    fn resolved_stroke_width(self) -> Pixels {
        if let Some(stroke_width) = self.stroke_width {
            let stroke_px = f32::from(stroke_width);
            return if stroke_px.is_finite() && stroke_px > 0.0 {
                stroke_width
            } else {
                px(0.0)
            };
        }
        let size_px = f32::from(self.size);
        if !size_px.is_finite() || size_px <= 0.0 {
            return px(0.0);
        }
        let scaled = size_px / STROKE_GLYPH_GRID * 2.2;
        px(scaled.clamp(1.3, 2.2))
    }
}

/// Isolated leaf view that owns [`DrawnIconClock`] so hover and active stroke
/// ticks never mutate parent state or re-render `.cached(...)` sibling views,
/// and incur zero frames or root re-renders at rest, during cooldown, or under
/// [`MotionPolicy::Reduced`].
struct DrawnIconLeaf {
    initialized: bool,
    props: DrawnIconProps,
    clock: DrawnIconClock,
    #[cfg(test)]
    last_sample: DrawnIconSample,
}

impl DrawnIconLeaf {
    const fn new() -> Self {
        Self {
            initialized: false,
            props: DrawnIconProps {
                glyph: StrokeGlyph::Sparkles,
                size: px(14.),
                stroke_width: None,
                color: None,
                policy: MotionPolicy::Reduced,
                external_hover_controlled: false,
            },
            clock: DrawnIconClock {
                hovered: false,
                anim_start: None,
                last_leave: None,
                has_played: false,
            },
            #[cfg(test)]
            last_sample: DrawnIconSample {
                progress: 1.0,
                show_ghost: false,
                animating: false,
            },
        }
    }

    const fn with_props(props: DrawnIconProps) -> Self {
        Self {
            initialized: true,
            props,
            clock: DrawnIconClock {
                hovered: false,
                anim_start: None,
                last_leave: None,
                has_played: false,
            },
            #[cfg(test)]
            last_sample: DrawnIconSample {
                progress: 1.0,
                show_ghost: false,
                animating: false,
            },
        }
    }
}

impl Render for DrawnIconLeaf {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        DrawnIconCanvas {
            leaf: cx.entity(),
            props: self.props,
        }
    }
}

struct DrawnIconCanvas {
    leaf: Entity<DrawnIconLeaf>,
    props: DrawnIconProps,
}

struct DrawnIconPrepaint {
    hitbox: Option<Hitbox>,
}

impl Element for DrawnIconCanvas {
    type RequestLayoutState = ();
    type PrepaintState = DrawnIconPrepaint;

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
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let size_px = self.props.resolved_size();
        let style = Style {
            size: Size {
                width: size_px.into(),
                height: size_px.into(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = (!self.props.external_hover_controlled)
            .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal));
        DrawnIconPrepaint { hitbox }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let now = cx.background_executor().now();
        let sample = self.leaf.update(cx, |leaf, _| {
            let sample = leaf.clock.sample(now, self.props.policy);
            #[cfg(test)]
            {
                leaf.last_sample = sample;
            }
            sample
        });

        let stroke_width = self.props.resolved_stroke_width();
        let foreground = self
            .props
            .color
            .unwrap_or_else(|| window.text_style().color);

        if sample.show_ghost
            && let Some(ghost_path) =
                self.props.glyph.build_path(bounds, stroke_width, 1.0)
        {
            window.paint_path(
                ghost_path,
                foreground.opacity(GHOST_TRACE_OPACITY),
            );
        }

        if let Some(stroke_path) =
            self.props
                .glyph
                .build_path(bounds, stroke_width, sample.progress)
        {
            window.paint_path(stroke_path, foreground);
        }

        if sample.animating {
            window.request_animation_frame();
        }

        if let Some(hitbox) = prepaint.hitbox.clone() {
            let move_leaf = self.leaf.clone();
            let move_policy = self.props.policy;
            window.on_mouse_event(
                move |_: &MouseMoveEvent,
                      _,
                      window: &mut Window,
                      cx: &mut App| {
                    let hovered = hitbox.is_hovered(window);
                    let now = cx.background_executor().now();
                    move_leaf.update(cx, |leaf, cx| {
                        if leaf.clock.set_hovered(hovered, now, move_policy) {
                            cx.notify();
                        }
                    });
                },
            );

            let exit_leaf = self.leaf.clone();
            let exit_policy = self.props.policy;
            window.on_mouse_event(
                move |_: &MouseExitEvent,
                      _,
                      _window: &mut Window,
                      cx: &mut App| {
                    let now = cx.background_executor().now();
                    exit_leaf.update(cx, |leaf, _| {
                        let _ = leaf.clock.set_hovered(false, now, exit_policy);
                    });
                },
            );
        }
    }
}

/// Lightweight handle allowing an enclosing menu row to trigger a child
/// [`DrawnIcon`]'s hover stroke animation directly.
///
/// Updates never mutate parent state or re-render `.cached(...)` sibling
/// views, and incur zero frames or root re-renders at rest, during cooldown,
/// or under [`MotionPolicy::Reduced`].
#[derive(Clone)]
pub struct DrawnIconController {
    leaf: Entity<DrawnIconLeaf>,
}

impl std::fmt::Debug for DrawnIconController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrawnIconController")
            .field("entity_id", &self.leaf.entity_id())
            .finish()
    }
}

impl DrawnIconController {
    /// Creates or retrieves a window-scoped controller keyed by `id`.
    #[must_use]
    pub fn use_for(
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let key: ElementId = (id.into(), "drawn-icon-leaf").into();
        let leaf = window.use_keyed_state(key, cx, |_, _| DrawnIconLeaf::new());
        Self { leaf }
    }

    /// Drives hover state from an enclosing menu item row, notifying ONLY the
    /// leaf icon entity when a new stroke animation actually starts.
    pub fn set_hovered(&self, hovered: bool, cx: &mut App) {
        let now = cx.background_executor().now();
        self.leaf.update(cx, |leaf, cx| {
            let policy = leaf.props.policy;
            if leaf.clock.set_hovered(hovered, now, policy) {
                cx.notify();
            }
        });
    }
}

/// Native GPUI vector stroke-draw icon element.
#[derive(IntoElement)]
#[must_use]
pub struct DrawnIcon {
    id: ElementId,
    props: DrawnIconProps,
    hovered_override: Option<bool>,
    controller: Option<DrawnIconController>,
}

impl std::fmt::Debug for DrawnIcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrawnIcon")
            .field("id", &self.id)
            .field("props", &self.props)
            .field("hovered_override", &self.hovered_override)
            .field("has_controller", &self.controller.is_some())
            .finish()
    }
}

impl DrawnIcon {
    /// Creates a `14px` vector icon with resting `progress = 1.0`.
    pub fn new(id: impl Into<ElementId>, glyph: StrokeGlyph) -> Self {
        Self {
            id: id.into(),
            props: DrawnIconProps {
                glyph,
                size: px(14.),
                stroke_width: None,
                color: None,
                policy: MotionPolicy::Reduced,
                external_hover_controlled: false,
            },
            hovered_override: None,
            controller: None,
        }
    }

    /// Overrides the square icon size (defaults to `14px`).
    pub const fn size(mut self, value: Pixels) -> Self {
        self.props.size = value;
        self
    }

    /// Overrides the stroke width in logical pixels (defaults to proportional
    /// width scaled from the `24x24` grid).
    pub const fn stroke_width(mut self, value: Pixels) -> Self {
        self.props.stroke_width = Some(value);
        self
    }

    /// Overrides foreground stroke color (defaults to inherited text color).
    pub fn color(mut self, value: impl Into<Hsla>) -> Self {
        self.props.color = Some(value.into());
        self
    }

    /// Sets the window's [`MotionPolicy`]. Under [`MotionPolicy::Reduced`],
    /// hover renders static `progress = 1.0` with `0` animation frames.
    pub const fn policy(mut self, policy: MotionPolicy) -> Self {
        self.props.policy = policy;
        self
    }

    /// Declaratively drives hover state from an enclosing row when the caller
    /// already tracks hover.
    pub const fn hovered(mut self, hovered: bool) -> Self {
        self.hovered_override = Some(hovered);
        self.props.external_hover_controlled = true;
        self
    }

    /// Connects this icon to a [`DrawnIconController`] for external row hover.
    ///
    /// Hover events drive the leaf icon directly without mutating parent state
    /// or re-rendering `.cached(...)` sibling views, keeping rest, cooldown,
    /// and [`MotionPolicy::Reduced`] at zero frames and zero root re-renders.
    pub fn controller(mut self, controller: DrawnIconController) -> Self {
        self.controller = Some(controller);
        self.props.external_hover_controlled = true;
        self
    }
}

impl RenderOnce for DrawnIcon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let leaf = if let Some(controller) = self.controller {
            controller.leaf
        } else {
            let key: ElementId = (self.id, "drawn-icon-leaf").into();
            let initial_props = self.props;
            window.use_keyed_state(key, cx, |_, _| {
                DrawnIconLeaf::with_props(initial_props)
            })
        };
        let now = cx.background_executor().now();
        leaf.update(cx, |state, cx| {
            let props_changed = state.initialized && state.props != self.props;
            state.props = self.props;
            state.initialized = true;
            let started = self.hovered_override.is_some_and(|hovered| {
                state.clock.set_hovered(hovered, now, self.props.policy)
            });
            if props_changed || started {
                cx.notify();
            }
        });
        let size_px = self.props.resolved_size();
        let mut cached_style = gpui::StyleRefinement::default();
        cached_style.size.width = Some(size_px.into());
        cached_style.size.height = Some(size_px.into());
        cached_style.flex_shrink = Some(0.0);
        leaf.cached(cached_style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_initial_glyphs_stay_within_24x24_grid_and_have_valid_stagger_windows()
     {
        let mut seen = std::collections::HashSet::new();
        for glyph in StrokeGlyph::ALL {
            assert!(
                seen.insert(glyph),
                "duplicate glyph in StrokeGlyph::ALL: {glyph:?}"
            );
            let strokes = glyph.strokes();
            assert!(!strokes.is_empty(), "{glyph:?} must declare strokes");
            for (idx, stroke) in strokes.iter().enumerate() {
                assert!(
                    stroke.start >= 0.0
                        && stroke.start < stroke.end
                        && stroke.end <= 1.0,
                    "{glyph:?} stroke {idx} has invalid stagger window {}..{}",
                    stroke.start,
                    stroke.end
                );
                assert!(
                    stroke.arc_length() > 0.5,
                    "{glyph:?} stroke {idx} must have positive arc length"
                );
                for segment in stroke.segments {
                    let coords: &[[f32; 2]] = match segment {
                        StrokeSegment::MoveTo(pt)
                        | StrokeSegment::LineTo(pt) => std::slice::from_ref(pt),
                        StrokeSegment::CubicTo { ctrl1, ctrl2, to } => {
                            &[*ctrl1, *ctrl2, *to]
                        }
                    };
                    for &[x, y] in coords {
                        assert!(
                            (0.0..=STROKE_GLYPH_GRID).contains(&x)
                                && (0.0..=STROKE_GLYPH_GRID).contains(&y),
                            "{glyph:?} coordinate ({x}, {y}) outside 24x24 grid"
                        );
                    }
                }
            }
        }
        assert_eq!(seen.len(), 11);
        for required in [
            StrokeGlyph::Sparkles,
            StrokeGlyph::Paperclip,
            StrokeGlyph::FolderOpen,
            StrokeGlyph::Plug,
            StrokeGlyph::ShieldCheck,
            StrokeGlyph::Link2,
            StrokeGlyph::FileText,
            StrokeGlyph::Table,
            StrokeGlyph::MessageSquare,
            StrokeGlyph::Check,
            StrokeGlyph::Sliders,
        ] {
            assert!(seen.contains(&required), "missing glyph {required:?}");
        }
    }

    #[test]
    fn de_casteljau_subdivision_is_exact_at_endpoints_and_midpoint() {
        let p0 = [0.0, 0.0];
        let p1 = [0.0, 12.0];
        let p2 = [12.0, 12.0];
        let p3 = [12.0, 0.0];

        let (_, _, at_zero) = de_casteljau_prefix(p0, p1, p2, p3, 0.0);
        assert!(point_distance(at_zero, p0) < 1e-5);

        let (c1_full, c2_full, at_one) =
            de_casteljau_prefix(p0, p1, p2, p3, 1.0);
        assert!(point_distance(c1_full, p1) < 1e-5);
        assert!(point_distance(c2_full, p2) < 1e-5);
        assert!(point_distance(at_one, p3) < 1e-5);

        let (_, _, mid) = de_casteljau_prefix(p0, p1, p2, p3, 0.5);
        // Symmetric cubic midpoint: x = 6.0, y = 0.75 * 12 = 9.0
        assert!((mid[0] - 6.0).abs() < 1e-4);
        assert!((mid[1] - 9.0).abs() < 1e-4);
    }

    #[test]
    fn build_path_handles_zero_partial_and_full_progress_for_every_glyph() {
        let bounds =
            Bounds::new(point(px(10.), px(10.)), gpui::size(px(14.), px(14.)));
        for glyph in StrokeGlyph::ALL {
            assert!(glyph.build_path(bounds, px(1.4), 0.0).is_none());
            assert!(glyph.build_path(bounds, px(1.4), 0.25).is_some());
            assert!(glyph.build_path(bounds, px(1.4), 0.65).is_some());
            assert!(glyph.build_path(bounds, px(1.4), 1.0).is_some());
        }
    }

    #[test]
    fn build_path_and_math_reject_non_finite_inputs() {
        let valid_bounds =
            Bounds::new(point(px(10.), px(10.)), gpui::size(px(14.), px(14.)));
        for bad_progress in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            assert!(
                StrokeGlyph::Sparkles
                    .build_path(valid_bounds, px(1.4), bad_progress)
                    .is_none(),
                "non-finite or negative progress {bad_progress} must return None"
            );
        }
        for bad_stroke in [px(f32::NAN), px(f32::INFINITY), px(0.0), px(-1.0)] {
            assert!(
                StrokeGlyph::Sparkles
                    .build_path(valid_bounds, bad_stroke, 1.0)
                    .is_none(),
                "non-finite or non-positive stroke width {bad_stroke:?} must return None"
            );
        }
        let bad_origin = Bounds::new(
            point(px(f32::NAN), px(10.)),
            gpui::size(px(14.), px(14.)),
        );
        assert!(
            StrokeGlyph::Sparkles
                .build_path(bad_origin, px(1.4), 1.0)
                .is_none()
        );
        let bad_size = Bounds::new(
            point(px(0.), px(0.)),
            gpui::size(px(f32::INFINITY), px(14.)),
        );
        assert!(
            StrokeGlyph::Sparkles
                .build_path(bad_size, px(1.4), 1.0)
                .is_none()
        );

        let invalid_window = StrokePath {
            segments: SPARKLES_MAIN,
            start: 0.6,
            end: 0.4,
        };
        assert_eq!(invalid_window.local_progress(0.5), 0.0);
        let nan_window = StrokePath {
            segments: SPARKLES_MAIN,
            start: f32::NAN,
            end: 1.0,
        };
        assert_eq!(nan_window.local_progress(0.5), 0.0);
        assert_eq!(SPARKLES_STROKES[0].local_progress(f32::NAN), 0.0);
        assert_eq!(SPARKLES_STROKES[0].local_progress(f32::INFINITY), 0.0);

        let (c1, c2, end) = de_casteljau_prefix(
            [0.0, 0.0],
            [4.0, 8.0],
            [8.0, 8.0],
            [12.0, 0.0],
            f32::NAN,
        );
        assert!(c1.iter().all(|v| v.is_finite()));
        assert!(c2.iter().all(|v| v.is_finite()));
        assert!(end.iter().all(|v| v.is_finite()));
        assert!(point_distance(end, [0.0, 0.0]) < 1e-6);

        let table =
            cubic_arc_table([0.0, 0.0], [0.0, 12.0], [12.0, 12.0], [12.0, 0.0]);
        assert_eq!(invert_cubic_arc_length(&table, f32::NAN), 0.0);
        assert_eq!(invert_cubic_arc_length(&table, f32::INFINITY), 0.0);

        let nan_props = DrawnIconProps {
            glyph: StrokeGlyph::Sparkles,
            size: px(f32::NAN),
            stroke_width: None,
            color: None,
            policy: MotionPolicy::Full,
            external_hover_controlled: false,
        };
        assert_eq!(nan_props.resolved_size(), px(0.0));
        assert_eq!(nan_props.resolved_stroke_width(), px(0.0));
    }

    #[test]
    fn append_truncated_stroke_handles_zero_length_and_exact_segment_boundary()
    {
        const TWO_SEGMENT_STROKE: StrokePath = StrokePath {
            segments: &[
                StrokeSegment::MoveTo([0.0, 0.0]),
                StrokeSegment::LineTo([0.0, 0.0]),
                StrokeSegment::LineTo([10.0, 0.0]),
                StrokeSegment::LineTo([10.0, 10.0]),
            ],
            start: 0.0,
            end: 1.0,
        };
        const CUBIC_BOUNDARY_STROKE: StrokePath = StrokePath {
            segments: &[
                StrokeSegment::MoveTo([0.0, 0.0]),
                StrokeSegment::CubicTo {
                    ctrl1: [0.0, 0.0],
                    ctrl2: [0.0, 0.0],
                    to: [0.0, 0.0],
                },
                StrokeSegment::CubicTo {
                    ctrl1: [0.0, 8.0],
                    ctrl2: [8.0, 8.0],
                    to: [8.0, 0.0],
                },
                StrokeSegment::CubicTo {
                    ctrl1: [8.0, 8.0],
                    ctrl2: [16.0, 8.0],
                    to: [16.0, 0.0],
                },
            ],
            start: 0.0,
            end: 1.0,
        };

        for (stroke, expected_half_points) in [
            (&TWO_SEGMENT_STROKE, 2_usize),
            (&CUBIC_BOUNDARY_STROKE, 4_usize),
        ] {
            let emitted = std::cell::RefCell::new(Vec::new());
            let to_window = |pt: [f32; 2]| {
                emitted.borrow_mut().push(pt);
                point(px(pt[0]), px(pt[1]))
            };
            let mut exact_half = PathBuilder::stroke(px(1.5));
            assert!(append_truncated_stroke(
                stroke,
                0.5,
                &to_window,
                &mut exact_half
            ));
            assert_eq!(
                emitted.borrow().len(),
                expected_half_points,
                "exact segment boundary must skip zero-length segments and stop before emitting a zero-length follow-up segment"
            );
            assert!(
                exact_half.build().is_ok(),
                "exact segment boundary must build clean stroke path"
            );

            let mut nan_builder = PathBuilder::stroke(px(1.5));
            assert!(!append_truncated_stroke(
                stroke,
                f32::NAN,
                &to_window,
                &mut nan_builder
            ));

            let mut full_builder = PathBuilder::stroke(px(1.5));
            assert!(append_truncated_stroke(
                stroke,
                1.0,
                &to_window,
                &mut full_builder
            ));
            assert!(full_builder.build().is_ok());
        }
    }

    #[test]
    fn clock_enforces_cooldown_and_reduced_motion_rules() {
        let t0 = Instant::now();
        let mut clock = DrawnIconClock::default();

        // Resting state starts complete with zero ghost trace.
        let rest = clock.sample(t0, MotionPolicy::Full);
        assert!((rest.progress - 1.0).abs() < f32::EPSILON);
        assert!(!rest.show_ghost);
        assert!(!rest.animating);

        // First hover enter starts animation at progress 0 with ghost trace.
        assert!(clock.set_hovered(true, t0, MotionPolicy::Full));
        let start = clock.sample(t0, MotionPolicy::Full);
        assert!(start.progress <= 0.001);
        assert!(start.show_ghost);
        assert!(start.animating);

        // Early leave + rapid re-enter (< 85% progress and < 120ms leave) must NOT retrigger.
        let t_early_leave = t0 + Duration::from_millis(30);
        assert!(!clock.set_hovered(false, t_early_leave, MotionPolicy::Full));
        let t_early_reenter = t_early_leave + Duration::from_millis(20);
        assert!(!clock.set_hovered(true, t_early_reenter, MotionPolicy::Full));
        let mid = clock.sample(t_early_reenter, MotionPolicy::Full);
        assert!(mid.progress > 0.1 && mid.progress < 1.0);

        // Once DRAW_STROKE elapses, sample settles to resting 1.0.
        let t_done = t0 + DRAW_STROKE;
        let done = clock.sample(t_done, MotionPolicy::Full);
        assert!((done.progress - 1.0).abs() < f32::EPSILON);
        assert!(!done.show_ghost);
        assert!(!done.animating);

        // Leaving for < 120ms after completion still blocks retrigger.
        let t_leave2 = t_done + Duration::from_millis(10);
        assert!(!clock.set_hovered(false, t_leave2, MotionPolicy::Full));
        assert!(!clock.set_hovered(
            true,
            t_leave2 + Duration::from_millis(80),
            MotionPolicy::Full
        ));

        // Leaving for >= 120ms after completion re-arms cleanly.
        let t_leave3 = t_leave2 + Duration::from_millis(100);
        assert!(!clock.set_hovered(false, t_leave3, MotionPolicy::Full));
        assert!(clock.set_hovered(
            true,
            t_leave3 + DRAW_ICON_REARM_COOLDOWN,
            MotionPolicy::Full
        ));

        // Reduced motion never starts animation and always samples static 1.0.
        let mut reduced = DrawnIconClock::default();
        assert!(!reduced.set_hovered(true, t0, MotionPolicy::Reduced));
        let static_sample = reduced.sample(t0, MotionPolicy::Reduced);
        assert!((static_sample.progress - 1.0).abs() < f32::EPSILON);
        assert!(!static_sample.show_ghost);
        assert!(!static_sample.animating);
    }

    struct CachedSiblingView {
        renders: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Render for CachedSiblingView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            use gpui::{ParentElement as _, Styled as _, div};
            self.renders.set(self.renders.get() + 1);
            div().w(px(120.)).h(px(24.)).child("Heavy Sibling")
        }
    }

    struct DrawnIconHarness {
        policy: MotionPolicy,
        controller: Option<DrawnIconController>,
        sibling: Entity<CachedSiblingView>,
        root_renders: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Render for DrawnIconHarness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            use gpui::{ParentElement as _, Styled as _, div};
            self.root_renders.set(self.root_renders.get() + 1);
            let controller = self
                .controller
                .get_or_insert_with(|| {
                    DrawnIconController::use_for("harness-icon", window, cx)
                })
                .clone();
            let mut sibling_style = gpui::StyleRefinement::default();
            sibling_style.size.width = Some(px(120.).into());
            sibling_style.size.height = Some(px(24.).into());
            div()
                .size(px(180.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(self.sibling.clone().cached(sibling_style))
                .child(
                    DrawnIcon::new("harness-icon", StrokeGlyph::Sparkles)
                        .size(px(14.))
                        .color(crate::ResolvedTheme::default().ink())
                        .policy(self.policy)
                        .controller(controller),
                )
        }
    }

    #[gpui::test]
    fn drawn_icon_animates_with_ghost_trace_cooldown_and_keeps_cached_siblings_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        assert!((GHOST_TRACE_OPACITY - 0.14).abs() < f32::EPSILON);

        let sibling_renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let root_renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let (view, cx) = cx.add_window_view({
            let sibling_renders = sibling_renders.clone();
            let root_renders = root_renders.clone();
            move |_, cx| DrawnIconHarness {
                policy: MotionPolicy::Full,
                controller: None,
                sibling: cx.new(|_| CachedSiblingView {
                    renders: sibling_renders,
                }),
                root_renders,
            }
        });
        cx.run_until_parked();
        assert_eq!(
            root_renders.get(),
            1,
            "initial mount must not trigger a spurious second root render"
        );

        let controller = cx
            .read_entity(&view, |view, _| view.controller.clone())
            .expect("controller initialized");
        let rest = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!((rest.progress - 1.0).abs() < f32::EPSILON);
        assert!(!rest.show_ghost);
        assert!(!rest.animating);
        assert_eq!(cx.update(Window::simulate_next_frame), 0);
        assert_eq!(
            root_renders.get(),
            1,
            "resting icon must not trigger root re-renders"
        );
        let sibling_before = sibling_renders.get();

        cx.update(|_, cx| controller.set_hovered(true, cx));
        cx.run_until_parked();
        let start = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!(start.show_ghost && start.animating && start.progress < 0.1);

        cx.executor().advance_clock(Duration::from_millis(60));
        assert!(cx.update(Window::simulate_next_frame) > 0);
        cx.run_until_parked();
        let mid = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!(mid.progress > start.progress && mid.progress < 1.0);
        assert!(mid.show_ghost);

        // Jitter (< 120ms leave) while in-flight must not reset progress.
        cx.update(|_, cx| controller.set_hovered(false, cx));
        cx.executor().advance_clock(Duration::from_millis(30));
        cx.update(|_, cx| controller.set_hovered(true, cx));
        cx.update(Window::simulate_next_frame);
        cx.run_until_parked();
        let after_jitter =
            cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!(after_jitter.progress >= mid.progress);

        cx.executor().advance_clock(DRAW_STROKE);
        cx.update(Window::simulate_next_frame);
        cx.run_until_parked();
        let settled = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!((settled.progress - 1.0).abs() < f32::EPSILON);
        assert!(!settled.show_ghost && !settled.animating);
        assert_eq!(cx.update(Window::simulate_next_frame), 0);
        let settled_root_renders = root_renders.get();
        cx.run_until_parked();
        assert_eq!(
            root_renders.get(),
            settled_root_renders,
            "settled icon must remain idle with zero further root re-renders"
        );
        assert_eq!(sibling_renders.get(), sibling_before);

        // Cooldown re-arm after leaving >= 120ms.
        cx.update(|_, cx| controller.set_hovered(false, cx));
        cx.executor().advance_clock(DRAW_ICON_REARM_COOLDOWN);
        cx.update(|_, cx| controller.set_hovered(true, cx));
        cx.run_until_parked();
        let rearmed = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!(
            rearmed.animating && rearmed.show_ghost && rearmed.progress < 0.2
        );
    }

    #[gpui::test]
    fn drawn_icon_reduced_motion_stays_static_with_zero_frames_and_zero_rerenders(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        let sibling_renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let root_renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let (view, cx) = cx.add_window_view({
            let root_renders = root_renders.clone();
            move |_, cx| DrawnIconHarness {
                policy: MotionPolicy::Reduced,
                controller: None,
                sibling: cx.new(|_| CachedSiblingView {
                    renders: sibling_renders,
                }),
                root_renders,
            }
        });
        cx.run_until_parked();
        assert_eq!(
            root_renders.get(),
            1,
            "initial reduced-motion mount must render exactly once"
        );

        let controller = cx
            .read_entity(&view, |view, _| view.controller.clone())
            .expect("controller initialized");

        cx.update(|_, cx| controller.set_hovered(true, cx));
        cx.run_until_parked();
        let sample = cx.update(|_, cx| controller.leaf.read(cx).last_sample);
        assert!((sample.progress - 1.0).abs() < f32::EPSILON);
        assert!(!sample.show_ghost && !sample.animating);
        assert_eq!(cx.update(Window::simulate_next_frame), 0);
        assert_eq!(root_renders.get(), 1);
    }
}
