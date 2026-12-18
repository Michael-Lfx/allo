//! Pure top-down tree layout, non-crossing Bezier bus routing, infinite-canvas
//! camera transforms, viewport culling (including edge bounding-box clipping),
//! and unified screen-to-world hit-testing.

use super::scene::{ProjectedScene, TeamWorkLane, WorkKey};

pub const SIDE_MARGIN_PX: f32 = 26.0;
pub const COL_GAP_PX: f32 = 12.0;
pub const MIN_CARD_WIDTH_PX: f32 = 168.0;
pub const MAX_CARD_WIDTH_PX: f32 = 216.0;
pub const CARD_HEIGHT_PX: f32 = 80.0;
pub const ROOT_WIDTH_PX: f32 = 228.0;
pub const ROOT_HEIGHT_PX: f32 = 72.0;
pub const ROOT_TOP_PX: f32 = 8.0;
pub const FIRST_ROW_TOP_PX: f32 = 120.0;
pub const ROW_STEP_PX: f32 = 112.0;
pub const BUS_SPINE_X_PX: f32 = 13.0;
pub const MIN_ZOOM: f32 = 0.45;
pub const MAX_ZOOM: f32 = 2.0;
pub const DRAG_THRESHOLD_PX: f32 = 4.0;
pub const COMPACT_LIST_THRESHOLD_PX: f32 =
    MIN_CARD_WIDTH_PX + SIDE_MARGIN_PX + SIDE_MARGIN_PX;

/// 2D point in logical world or screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CanvasPoint {
    pub x: f32,
    pub y: f32,
}

impl CanvasPoint {
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Axis-aligned rectangle in logical world or screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CanvasRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl CanvasRect {
    #[must_use]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn right(&self) -> f32 {
        self.x + self.width
    }

    #[must_use]
    pub const fn bottom(&self) -> f32 {
        self.y + self.height
    }

    #[must_use]
    pub const fn center_x(&self) -> f32 {
        self.x + self.width / 2.0
    }

    #[must_use]
    pub const fn center_y(&self) -> f32 {
        self.y + self.height / 2.0
    }

    #[must_use]
    pub const fn contains(&self, pt: CanvasPoint) -> bool {
        pt.x >= self.x
            && pt.x <= self.right()
            && pt.y >= self.y
            && pt.y <= self.bottom()
    }

    #[must_use]
    pub const fn intersects(&self, other: &Self) -> bool {
        self.x <= other.right()
            && self.right() >= other.x
            && self.y <= other.bottom()
            && self.bottom() >= other.y
    }

    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self.right().max(other.right());
        let max_y = self.bottom().max(other.bottom());
        Self::new(
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        )
    }

    #[must_use]
    pub fn expand(&self, margin: f32) -> Self {
        Self::new(
            self.x - margin,
            self.y - margin,
            margin.mul_add(2.0, self.width).max(0.0),
            margin.mul_add(2.0, self.height).max(0.0),
        )
    }
}

/// Infinite-canvas camera sharing one single transform across rendering and
/// hit-testing (`world = (cursor - origin - pan) / zoom`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TeamCanvasCamera {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
    pub user_adjusted: bool,
}

impl Default for TeamCanvasCamera {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
            user_adjusted: false,
        }
    }
}

impl TeamCanvasCamera {
    #[must_use]
    pub const fn sanitized(mut self) -> Self {
        if !self.pan_x.is_finite() {
            self.pan_x = 0.0;
        }
        if !self.pan_y.is_finite() {
            self.pan_y = 0.0;
        }
        if !self.zoom.is_finite() {
            self.zoom = 1.0;
        }
        self.zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self
    }

    #[must_use]
    pub fn screen_to_world(
        &self,
        cursor: CanvasPoint,
        origin: CanvasPoint,
    ) -> CanvasPoint {
        let z = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        CanvasPoint::new(
            (cursor.x - origin.x - self.pan_x) / z,
            (cursor.y - origin.y - self.pan_y) / z,
        )
    }

    #[must_use]
    pub fn world_to_screen(
        &self,
        world: CanvasPoint,
        origin: CanvasPoint,
    ) -> CanvasPoint {
        let z = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        CanvasPoint::new(
            world.x.mul_add(z, origin.x + self.pan_x),
            world.y.mul_add(z, origin.y + self.pan_y),
        )
    }

    #[must_use]
    pub fn world_rect_to_screen(
        &self,
        rect: CanvasRect,
        origin: CanvasPoint,
    ) -> CanvasRect {
        let z = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let tl = self.world_to_screen(CanvasPoint::new(rect.x, rect.y), origin);
        CanvasRect::new(tl.x, tl.y, rect.width * z, rect.height * z)
    }

    #[must_use]
    pub fn viewport_world_rect(
        &self,
        viewport_w: f32,
        viewport_h: f32,
    ) -> CanvasRect {
        let z = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let w = viewport_w.max(1.0);
        let h = viewport_h.max(1.0);
        CanvasRect::new(-self.pan_x / z, -self.pan_y / z, w / z, h / z)
    }

    /// Cursor-anchored zoom: keeps the world point underneath `cursor` fixed
    /// at `cursor` (`newPan = cursor - origin - world * newZoom`).
    pub fn zoom_at(
        &mut self,
        cursor: CanvasPoint,
        origin: CanvasPoint,
        target_zoom: f32,
    ) {
        let world = self.screen_to_world(cursor, origin);
        let next_zoom = if target_zoom.is_finite() {
            target_zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            self.zoom
        };
        self.pan_x = world.x.mul_add(-next_zoom, cursor.x - origin.x);
        self.pan_y = world.y.mul_add(-next_zoom, cursor.y - origin.y);
        self.zoom = next_zoom;
        self.user_adjusted = true;
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        if dx.is_finite() {
            self.pan_x += dx;
        }
        if dy.is_finite() {
            self.pan_y += dy;
        }
        self.user_adjusted = true;
    }

    pub const fn reset(&mut self) {
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.zoom = 1.0;
        self.user_adjusted = false;
    }

    /// Fits `content` cleanly inside `(viewport_w, viewport_h)` with comfortable
    /// padding, capping auto-zoom at `1.0` so small trees do not blow up.
    pub fn fit_to_rect(
        &mut self,
        content: CanvasRect,
        viewport_w: f32,
        viewport_h: f32,
        mark_manual: bool,
    ) {
        let vw = viewport_w.max(1.0);
        let vh = viewport_h.max(1.0);
        if content.width <= 0.0 || content.height <= 0.0 {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            self.zoom = 1.0;
            self.user_adjusted = mark_manual;
            return;
        }
        let pad = 20.0_f32;
        let avail_w = pad.mul_add(-2.0, vw).max(40.0);
        let avail_h = pad.mul_add(-2.0, vh).max(40.0);
        let scale = (avail_w / content.width)
            .min(avail_h / content.height)
            .clamp(MIN_ZOOM, 1.0);
        let scaled_w = content.width * scale;
        let scaled_h = content.height * scale;
        self.zoom = scale;
        self.pan_x = content.x.mul_add(-scale, (vw - scaled_w) * 0.5);
        self.pan_y = if scaled_h < avail_h {
            content.y.mul_add(-scale, pad)
        } else {
            content.y.mul_add(-scale, (vh - scaled_h) * 0.5)
        };
        self.user_adjusted = mark_manual;
    }
}

/// Identifies a selectable node in the team tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TeamNodeId {
    Root,
    Member(WorkKey),
    IdleCluster,
}

/// One placed card in world coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedTreeNode {
    pub id: TeamNodeId,
    pub rect: CanvasRect,
    pub row: usize,
    pub col: usize,
    pub lane: Option<TeamWorkLane>,
    pub member_index: Option<usize>,
}

/// Cubic Bezier segment in world coordinates (`p0 -> c1 -> c2 -> p3`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicBezierSegment {
    pub p0: CanvasPoint,
    pub c1: CanvasPoint,
    pub c2: CanvasPoint,
    pub p3: CanvasPoint,
}

impl CubicBezierSegment {
    #[must_use]
    pub fn bounds(&self) -> CanvasRect {
        let min_x = self.p0.x.min(self.c1.x).min(self.c2.x).min(self.p3.x);
        let max_x = self.p0.x.max(self.c1.x).max(self.c2.x).max(self.p3.x);
        let min_y = self.p0.y.min(self.c1.y).min(self.c2.y).min(self.p3.y);
        let max_y = self.p0.y.max(self.c1.y).max(self.c2.y).max(self.p3.y);
        CanvasRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

/// Semantic parent-to-child connector from Root (Lead) to a member or idle
/// cluster card, routed along clean gutters so edges never cross upper cards.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamEdgeGeometry {
    pub target: TeamNodeId,
    pub lane: TeamWorkLane,
    pub segments: Vec<CubicBezierSegment>,
    pub bbox: CanvasRect,
    pub uses_side_bus: bool,
}

/// Complete top-down tree layout in logical world pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamTreeLayout {
    pub container_width: f32,
    pub compact_list: bool,
    pub cols: usize,
    pub rows: usize,
    pub card_width: f32,
    pub root: Option<PlacedTreeNode>,
    pub children: Vec<PlacedTreeNode>,
    pub edges: Vec<TeamEdgeGeometry>,
    pub content_bounds: CanvasRect,
}

/// Responsive column capacity per R8 `18-CANVAS-LIFECYCLE.md` §4:
/// `clamp(floor((W - 52 + 12) / 180), 1, 4)`.
/// `399 -> 1`, `400 -> 2`, `580 -> 3`, `760 -> 4`.
#[must_use]
pub fn column_capacity(container_width: f32) -> usize {
    let w = if container_width.is_finite() {
        container_width.max(0.0)
    } else {
        400.0
    };
    let raw = ((SIDE_MARGIN_PX.mul_add(-2.0, w) + COL_GAP_PX)
        / (MIN_CARD_WIDTH_PX + COL_GAP_PX))
        .floor();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped strictly into [1.0, 4.0]"
    )]
    {
        raw.clamp(1.0, 4.0) as usize
    }
}

/// Computes card width honoring `[SIDE_MARGIN_PX, container_width - SIDE_MARGIN_PX]`
/// and capping at `MAX_CARD_WIDTH_PX` (`216px`).
#[must_use]
pub fn compute_card_width(container_width: f32, cols: usize) -> f32 {
    let c = cols.max(1) as f32;
    let avail = (c - 1.0)
        .mul_add(-COL_GAP_PX, SIDE_MARGIN_PX.mul_add(-2.0, container_width))
        .max(120.0);
    (avail / c).min(MAX_CARD_WIDTH_PX)
}

/// Computes the deterministic top-down tree layout for `projected`.
///
/// Returns an empty layout (`root = None`, `rows = 0`) when
/// `projected.should_draw_tree` is `false` so zero-member scenes never draw a
/// fake tree.
#[must_use]
pub fn compute_tree_layout(
    projected: &ProjectedScene,
    container_width: f32,
) -> TeamTreeLayout {
    let w = if container_width.is_finite() {
        container_width.max(160.0)
    } else {
        480.0
    };
    let cols = column_capacity(w);
    let compact_list = w < COMPACT_LIST_THRESHOLD_PX;
    let card_width = compute_card_width(w, cols);

    if !projected.should_draw_tree {
        return TeamTreeLayout {
            container_width: w,
            compact_list,
            cols,
            rows: 0,
            card_width,
            root: None,
            children: Vec::new(),
            edges: Vec::new(),
            content_bounds: CanvasRect::default(),
        };
    }

    let has_idle_cluster = !projected.folded_idle.is_empty();
    let total_cards =
        projected.visible_members.len() + usize::from(has_idle_cluster);
    let rows = total_cards.div_ceil(cols);

    let root_w = ROOT_WIDTH_PX.min(SIDE_MARGIN_PX.mul_add(-2.0, w).max(120.0));
    let root_x = ((w - root_w) * 0.5).max(SIDE_MARGIN_PX);
    let root_rect =
        CanvasRect::new(root_x, ROOT_TOP_PX, root_w, ROOT_HEIGHT_PX);
    let root = PlacedTreeNode {
        id: TeamNodeId::Root,
        rect: root_rect,
        row: 0,
        col: 0,
        lane: None,
        member_index: None,
    };

    let grid_w =
        ((cols - 1) as f32).mul_add(COL_GAP_PX, (cols as f32) * card_width);
    let grid_left = ((w - grid_w) * 0.5).max(SIDE_MARGIN_PX);

    let mut children = Vec::with_capacity(total_cards);
    for (idx, member) in projected.visible_members.iter().enumerate() {
        let row = idx / cols;
        let col = idx % cols;
        let x = (col as f32).mul_add(card_width + COL_GAP_PX, grid_left);
        let y = (row as f32).mul_add(ROW_STEP_PX, FIRST_ROW_TOP_PX);
        children.push(PlacedTreeNode {
            id: TeamNodeId::Member(member.node.key.clone()),
            rect: CanvasRect::new(x, y, card_width, CARD_HEIGHT_PX),
            row,
            col,
            lane: Some(member.lane),
            member_index: Some(idx),
        });
    }
    if has_idle_cluster {
        let idx = projected.visible_members.len();
        let row = idx / cols;
        let col = idx % cols;
        let x = (col as f32).mul_add(card_width + COL_GAP_PX, grid_left);
        let y = (row as f32).mul_add(ROW_STEP_PX, FIRST_ROW_TOP_PX);
        children.push(PlacedTreeNode {
            id: TeamNodeId::IdleCluster,
            rect: CanvasRect::new(x, y, card_width, CARD_HEIGHT_PX),
            row,
            col,
            lane: Some(TeamWorkLane::Idle),
            member_index: None,
        });
    }

    let root_port = CanvasPoint::new(root_rect.center_x(), root_rect.bottom());
    let mut edges = Vec::with_capacity(children.len());
    let mut content_bounds = root_rect;

    for child in &children {
        content_bounds = content_bounds.union(&child.rect);
        let edge = build_parent_edge(
            root_port,
            child,
            child.lane.unwrap_or(TeamWorkLane::Idle),
        );
        content_bounds = content_bounds.union(&edge.bbox);
        edges.push(edge);
    }

    TeamTreeLayout {
        container_width: w,
        compact_list,
        cols,
        rows,
        card_width,
        root: Some(root),
        children,
        edges,
        content_bounds,
    }
}

/// Builds a smooth Bezier connector from `root_port` to `child`'s top center.
///
/// - Row 0 connects directly downward with a clean vertical S-curve inside the
///   root-to-row-0 gap `(80..120px)`.
/// - Rows `>= 1` route through the left side bus (`BUS_SPINE_X_PX = 13px`,
///   strictly outside the `26px` side margin) and enter the horizontal gutter
///   `16px` above the target row, guaranteeing zero crossings over upper cards
///   and never misrepresenting wrapped rows as parent-child edges.
fn build_parent_edge(
    root_port: CanvasPoint,
    child: &PlacedTreeNode,
    lane: TeamWorkLane,
) -> TeamEdgeGeometry {
    let target_port = CanvasPoint::new(child.rect.center_x(), child.rect.y);
    let (segments, uses_side_bus) = if child.row == 0 {
        let mid_y = f32::midpoint(root_port.y, target_port.y);
        let seg = CubicBezierSegment {
            p0: root_port,
            c1: CanvasPoint::new(root_port.x, mid_y),
            c2: CanvasPoint::new(target_port.x, mid_y),
            p3: target_port,
        };
        (vec![seg], false)
    } else {
        let top_rail_y = FIRST_ROW_TOP_PX - 18.0;
        let row_gutter_y = child.rect.y - 16.0;
        let bus_x = BUS_SPINE_X_PX;

        let p_top_corner = CanvasPoint::new(bus_x, top_rail_y);
        let p_row_corner = CanvasPoint::new(bus_x, row_gutter_y);
        let p_above_card = CanvasPoint::new(target_port.x, row_gutter_y);

        // 1. Root bottom -> left bus entry (inside root-to-row-0 corridor)
        let s1 = CubicBezierSegment {
            p0: root_port,
            c1: CanvasPoint::new(root_port.x, top_rail_y),
            c2: CanvasPoint::new(bus_x + 28.0, top_rail_y),
            p3: p_top_corner,
        };
        // 2. Vertical bus spine strictly inside the left margin gutter
        let bus_mid_y = f32::midpoint(top_rail_y, row_gutter_y);
        let s2 = CubicBezierSegment {
            p0: p_top_corner,
            c1: CanvasPoint::new(bus_x, bus_mid_y),
            c2: CanvasPoint::new(bus_x, bus_mid_y),
            p3: p_row_corner,
        };
        // 3. Horizontal gutter above target row -> smooth drop into card top
        let s3 = CubicBezierSegment {
            p0: p_row_corner,
            c1: CanvasPoint::new(
                f32::midpoint(bus_x, p_above_card.x),
                row_gutter_y,
            ),
            c2: CanvasPoint::new(target_port.x, row_gutter_y),
            p3: target_port,
        };
        (vec![s1, s2, s3], true)
    };

    let mut bbox = segments[0].bounds();
    for seg in &segments[1..] {
        bbox = bbox.union(&seg.bounds());
    }
    // Expand bbox slightly for stroke width so culling never clips edge edges.
    let bbox = bbox.expand(4.0);

    TeamEdgeGeometry {
        target: child.id.clone(),
        lane,
        segments,
        bbox,
        uses_side_bus,
    }
}

/// Summary of viewport-culled visible elements and off-screen active nodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasVisibilityPlan {
    pub show_root: bool,
    pub visible_child_indices: Vec<usize>,
    pub visible_edge_indices: Vec<usize>,
    pub offscreen_active_count: usize,
    pub offscreen_active_bounds: Option<CanvasRect>,
}

/// Culls off-screen cards by row/rect intersection while keeping EVERY edge
/// whose bounding box intersects the viewport (never testing endpoints only!).
#[must_use]
pub fn compute_visibility_plan(
    layout: &TeamTreeLayout,
    camera: &TeamCanvasCamera,
    viewport_w: f32,
    viewport_h: f32,
) -> CanvasVisibilityPlan {
    let vp_world = camera.viewport_world_rect(viewport_w, viewport_h);
    let cull_rect = vp_world.expand(24.0);

    let show_root = layout
        .root
        .as_ref()
        .is_some_and(|root| root.rect.intersects(&cull_rect));

    let mut visible_child_indices = Vec::new();
    let mut offscreen_active_count = 0_usize;
    let mut offscreen_active_bounds: Option<CanvasRect> = None;

    for (idx, child) in layout.children.iter().enumerate() {
        if child.rect.intersects(&cull_rect) {
            visible_child_indices.push(idx);
        }
        let is_urgent_or_active = matches!(
            child.lane,
            Some(
                TeamWorkLane::Attention
                    | TeamWorkLane::Problem
                    | TeamWorkLane::Active
            )
        );
        if is_urgent_or_active && !child.rect.intersects(&vp_world) {
            offscreen_active_count += 1;
            offscreen_active_bounds = Some(match offscreen_active_bounds {
                Some(acc) => acc.union(&child.rect),
                None => child.rect,
            });
        }
    }

    let mut visible_edge_indices = Vec::new();
    for (idx, edge) in layout.edges.iter().enumerate() {
        if edge.bbox.intersects(&cull_rect) {
            visible_edge_indices.push(idx);
        }
    }

    CanvasVisibilityPlan {
        show_root,
        visible_child_indices,
        visible_edge_indices,
        offscreen_active_count,
        offscreen_active_bounds,
    }
}

/// Unified hit-test using the exact same camera transform as painting.
#[must_use]
pub fn hit_test_screen(
    layout: &TeamTreeLayout,
    camera: &TeamCanvasCamera,
    cursor: CanvasPoint,
    origin: CanvasPoint,
) -> Option<TeamNodeId> {
    let world = camera.screen_to_world(cursor, origin);
    if let Some(root) = &layout.root
        && root.rect.contains(world)
    {
        return Some(root.id.clone());
    }
    for child in layout.children.iter().rev() {
        if child.rect.contains(world) {
            return Some(child.id.clone());
        }
    }
    None
}

/// Preserves user camera position across scene/layout updates (`V04`).
///
/// Never hijacks a manually adjusted viewport; if a selected node moved in
/// world space, shifts `pan` to keep that selected node anchored on screen.
pub fn preserve_manual_camera(
    camera: &mut TeamCanvasCamera,
    prev_layout: &TeamTreeLayout,
    next_layout: &TeamTreeLayout,
    selected: Option<&TeamNodeId>,
) {
    if !camera.user_adjusted {
        return;
    }
    let Some(sel) = selected else {
        return;
    };
    let prev_rect = find_node_rect(prev_layout, sel);
    let next_rect = find_node_rect(next_layout, sel);
    if let (Some(old_r), Some(new_r)) = (prev_rect, next_rect) {
        let dx = (new_r.center_x() - old_r.center_x()) * camera.zoom;
        let dy = (new_r.center_y() - old_r.center_y()) * camera.zoom;
        camera.pan_x -= dx;
        camera.pan_y -= dy;
    }
}

#[must_use]
pub fn find_node_rect(
    layout: &TeamTreeLayout,
    id: &TeamNodeId,
) -> Option<CanvasRect> {
    if matches!(id, TeamNodeId::Root) {
        return layout.root.as_ref().map(|n| n.rect);
    }
    layout.children.iter().find(|n| &n.id == id).map(|n| n.rect)
}
