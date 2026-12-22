//! Native GPUI infinite-canvas team collaboration view (`TeamCanvasView`).
//!
//! Strictly read-only: emits selection, read-only detail intent, idle-group
//! toggle, camera, and off-screen locate events only. Schedules zero continuous
//! animation frames at rest, zero per-node timers, zero disk I/O, and zero
//! engine locks.

use flowy_ui as theme;
use gpui::{
    Bounds, ClickEvent, Context, EventEmitter, IntoElement, Pixels, Render,
    Subscription, Window, div, point, prelude::*, px,
};

use super::TeamCanvasEvent;
use super::layout::{
    CanvasPoint, CanvasRect, TeamCanvasCamera, TeamNodeId, TeamTreeLayout,
    compute_tree_layout, compute_visibility_plan, hit_test_screen,
    preserve_manual_camera,
};
use super::lifecycle::{SceneApplyOutcome, SceneLifecycleGuard};
use super::scene::{
    ProjectedScene, TeamCanvasLabels, TeamCanvasScene, TeamStageKind,
    TeamWorkLane, WorkKey, project_scene,
};
use super::viewport::CanvasDragState;

const DEFAULT_VIEWPORT_WIDTH_PX: f32 = 520.0;
const DEFAULT_VIEWPORT_HEIGHT_PX: f32 = 420.0;
pub(in crate::team) const ZOOM_STEP_FACTOR: f32 = 1.2;
const SESSION_GROUP_MIN: usize = 3;

/// Diagnostic snapshot of the latest viewport culling pass for deterministic
/// regression assertions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanvasCullStats {
    pub total_nodes: usize,
    pub rendered_nodes: usize,
    pub total_edges: usize,
    pub rendered_edges: usize,
    pub offscreen_active_count: usize,
}

/// Standalone reusable native GPUI team collaboration canvas component.
pub struct TeamCanvasView {
    pub(in crate::team) theme: theme::ResolvedTheme,
    pub(in crate::team) labels: TeamCanvasLabels,
    scene: Option<TeamCanvasScene>,
    lifecycle: SceneLifecycleGuard,
    pub(in crate::team) session_members: bool,
    pub(in crate::team) idle_expanded: bool,
    pub(in crate::team) selected: Option<TeamNodeId>,
    selected_folded_member: Option<WorkKey>,
    detail_open: Option<WorkKey>,
    pub(in crate::team) camera: TeamCanvasCamera,
    pub(in crate::team) viewport_bounds: Bounds<Pixels>,
    pub(in crate::team) viewport_measured: bool,
    pub(in crate::team) container_width_px: f32,
    pub(in crate::team) drag_state: Option<CanvasDragState>,
    pub(in crate::team) suppress_next_click: bool,
    prev_member_order: Vec<WorkKey>,
    last_cull_stats: CanvasCullStats,
    _theme_sub: Subscription,
}

impl EventEmitter<TeamCanvasEvent> for TeamCanvasView {}

impl std::fmt::Debug for TeamCanvasView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamCanvasView")
            .field("idle_expanded", &self.idle_expanded)
            .field("selected", &self.selected)
            .field("detail_open", &self.detail_open)
            .field("camera", &self.camera)
            .field("last_cull_stats", &self.last_cull_stats)
            .finish_non_exhaustive()
    }
}

impl TeamCanvasView {
    #[must_use]
    pub fn for_session(
        ui: theme::UiContext,
        labels: TeamCanvasLabels,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut view = Self::new(ui, labels, cx);
        view.session_members = true;
        view
    }

    // Use the deduplicated lanes, including blocker promotions. Only session
    // views combine standby and finished members into a single group.
    fn project(
        &self,
        scene: &TeamCanvasScene,
        expanded: bool,
        order: &[WorkKey],
    ) -> ProjectedScene {
        if !self.session_members {
            return project_scene(scene, expanded, order);
        }
        let mut projected = project_scene(scene, false, order);
        // Keep attention lanes first and running work above the queued backlog.
        projected.visible_members.sort_by_key(|m| {
            (m.lane, m.node.state == flowy_agent::ChildWorkState::Queued)
        });
        projected.folded_idle.append(&mut projected.history_members);
        projected.should_draw_tree |= !projected.folded_idle.is_empty();
        if expanded || projected.folded_idle.len() < SESSION_GROUP_MIN {
            projected.visible_members.append(&mut projected.folded_idle);
        }
        projected
    }

    pub(super) fn can_collapse(&self, projected: &ProjectedScene) -> bool {
        if !self.idle_expanded {
            return false;
        }
        let minimum = if self.session_members {
            SESSION_GROUP_MIN
        } else {
            1
        };
        projected
            .visible_members
            .iter()
            .filter(|m| {
                m.lane == TeamWorkLane::Idle
                    || (self.session_members && m.lane == TeamWorkLane::History)
            })
            .take(minimum)
            .count()
            == minimum
    }

    pub fn new(
        ui: theme::UiContext,
        labels: TeamCanvasLabels,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let resolved = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |view, theme_entity, cx| {
            view.theme = theme_entity.read(cx).resolved();
            cx.notify();
        });
        Self {
            theme: resolved,
            labels,
            scene: None,
            lifecycle: SceneLifecycleGuard::default(),
            session_members: false,
            idle_expanded: false,
            selected: None,
            selected_folded_member: None,
            detail_open: None,
            camera: TeamCanvasCamera::default(),
            viewport_bounds: Bounds::new(
                point(px(0.), px(0.)),
                gpui::size(
                    px(DEFAULT_VIEWPORT_WIDTH_PX),
                    px(DEFAULT_VIEWPORT_HEIGHT_PX),
                ),
            ),
            viewport_measured: false,
            container_width_px: DEFAULT_VIEWPORT_WIDTH_PX,
            drag_state: None,
            suppress_next_click: false,
            prev_member_order: Vec::new(),
            last_cull_stats: CanvasCullStats::default(),
            _theme_sub: theme_sub,
        }
    }

    /// Replaces the injected labels (e.g. on locale change).
    pub fn set_labels(
        &mut self,
        labels: TeamCanvasLabels,
        cx: &mut Context<'_, Self>,
    ) {
        self.labels = labels;
        cx.notify();
    }

    /// Returns the current resolved theme snapshot (follows `UiContext::theme`).
    #[must_use]
    pub const fn theme(&self) -> theme::ResolvedTheme {
        self.theme
    }

    #[must_use]
    pub const fn camera(&self) -> TeamCanvasCamera {
        self.camera
    }

    #[must_use]
    pub const fn idle_expanded(&self) -> bool {
        self.idle_expanded
    }

    #[must_use]
    pub const fn selected(&self) -> Option<&TeamNodeId> {
        self.selected.as_ref()
    }

    #[must_use]
    pub const fn detail_open(&self) -> Option<&WorkKey> {
        self.detail_open.as_ref()
    }

    #[must_use]
    pub const fn last_cull_stats(&self) -> CanvasCullStats {
        self.last_cull_stats
    }

    /// Installs a host-projected read-only scene, guarding scope and generation
    /// ordering while preserving manual camera and valid selection.
    pub fn sync_scene(
        &mut self,
        scene: TeamCanvasScene,
        cx: &mut Context<'_, Self>,
    ) -> SceneApplyOutcome {
        let outcome = self.lifecycle.accept_scene(&scene);
        match outcome {
            SceneApplyOutcome::RejectedStaleGeneration => {
                return outcome;
            }
            SceneApplyOutcome::ClearedHidden => {
                self.scene = Some(scene);
                self.clear_transient_view_state();
                cx.notify();
                return outcome;
            }
            SceneApplyOutcome::AppliedScopeSwitched => {
                self.clear_transient_view_state();
                let projected = self.project(&scene, self.idle_expanded, &[]);
                let layout =
                    compute_tree_layout(&projected, self.container_width_px);
                self.prev_member_order = projected.member_order;
                self.scene = Some(scene);
                if layout.root.is_some() {
                    self.fit_tree(layout.content_bounds, false);
                }
                cx.notify();
                return outcome;
            }
            SceneApplyOutcome::AppliedSameScope => {}
        }

        let prev_layout = self.current_layout();
        let next_projected =
            self.project(&scene, self.idle_expanded, &self.prev_member_order);
        // Once the group disappears, a later group starts collapsed again.
        if self.session_members
            && self.idle_expanded
            && !self.can_collapse(&next_projected)
        {
            self.idle_expanded = false;
        }
        let next_layout =
            compute_tree_layout(&next_projected, self.container_width_px);

        self.reconcile_selection_after_update(&scene, &next_projected);
        if let Some(prev) = prev_layout.as_ref().filter(|l| l.root.is_some()) {
            self.preserve_camera_after_layout(prev, &next_layout);
        } else if !self.camera.user_adjusted && next_layout.root.is_some() {
            self.fit_tree(next_layout.content_bounds, false);
        }
        self.prev_member_order = next_projected.member_order;
        self.scene = Some(scene);
        cx.notify();
        outcome
    }

    /// Immediately revokes visibility, wiping all displayed titles, counts,
    /// selection, and open member detail.
    pub fn revoke_scope(&mut self, cx: &mut Context<'_, Self>) {
        self.lifecycle.revoke();
        self.scene = None;
        self.clear_transient_view_state();
        cx.notify();
    }

    /// Toggles the standby/idle cluster expansion without duplicating nodes.
    pub fn toggle_idle_group(&mut self, cx: &mut Context<'_, Self>) {
        let prev_layout = self.current_layout();
        self.idle_expanded = !self.idle_expanded;
        if let (Some(prev), Some(scene)) =
            (prev_layout.as_ref(), self.scene.as_ref())
        {
            let projected = self.project(
                scene,
                self.idle_expanded,
                &self.prev_member_order,
            );
            let next = compute_tree_layout(&projected, self.container_width_px);
            self.reconcile_folded_selection(&projected);
            self.preserve_camera_after_layout(prev, &next);
        }
        cx.emit(TeamCanvasEvent::ToggleIdleGroup {
            expanded: self.idle_expanded,
        });
        cx.notify();
    }

    pub(super) fn preserve_camera_after_layout(
        &mut self,
        prev: &TeamTreeLayout,
        next: &TeamTreeLayout,
    ) {
        preserve_manual_camera(
            &mut self.camera,
            prev,
            next,
            self.selected.as_ref(),
        );
        // A shorter tree can leave a deep scroll beyond the last row.
        if self.session_members
            && self.camera.pan_y < 0.
            && next.content_bounds.bottom() < prev.content_bounds.bottom()
        {
            self.clamp_session_scroll(next.content_bounds);
        }
    }

    // Session cards have fixed-size text. Fit the responsive width, keeping
    // the first row in view even when the tree extends below the viewport.
    pub(super) fn fit_tree(&mut self, bounds: CanvasRect, manual: bool) {
        if self.session_members {
            // The layout already accounts for the drawer margins.
            self.camera.reset();
            self.camera.user_adjusted = manual;
        } else {
            self.camera.fit_to_rect(
                bounds,
                self.viewport_width_px(),
                self.viewport_height_px(),
                manual,
            );
        }
    }

    /// Fits the session tree width or the complete task tree.
    pub fn fit_to_content(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(layout) = self.current_layout()
            && layout.root.is_some()
        {
            self.fit_tree(layout.content_bounds, true);
            cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
            cx.notify();
        }
    }

    /// Resets pan and zoom back to `(0, 0, 1.0)` and re-enables initial auto-fit.
    pub fn reset_camera(&mut self, cx: &mut Context<'_, Self>) {
        self.camera.reset();
        cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
        cx.notify();
    }

    pub(super) fn zoom_at_point(
        &mut self,
        cursor: CanvasPoint,
        origin: CanvasPoint,
        factor: f32,
    ) {
        // Keep enough height for two lines of unscaled session text.
        let zoom = self.camera.zoom * factor;
        self.camera.zoom_at(
            cursor,
            origin,
            if self.session_members {
                zoom.max(0.85)
            } else {
                zoom
            },
        );
    }

    /// Zooms smoothly around the viewport center (toolbar `+`/`-`).
    pub fn zoom_by_factor(&mut self, factor: f32, cx: &mut Context<'_, Self>) {
        let origin = self.viewport_origin();
        let center = CanvasPoint::new(
            self.viewport_width_px().mul_add(0.5, origin.x),
            self.viewport_height_px().mul_add(0.5, origin.y),
        );
        self.zoom_at_point(center, origin, factor);
        cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
        cx.notify();
    }

    /// Pans the camera to bring off-screen active/attention/problem nodes into
    /// view without touching any parent chat or composer state.
    pub fn locate_offscreen_activity(&mut self, cx: &mut Context<'_, Self>) {
        let Some(layout) = self.current_layout() else {
            return;
        };
        let vis = compute_visibility_plan(
            &layout,
            &self.camera,
            self.viewport_width_px(),
            self.viewport_height_px(),
        );
        if let Some(bounds) = vis.offscreen_active_bounds {
            if self.session_members {
                let viewport = self.camera.viewport_world_rect(
                    self.viewport_width_px(),
                    self.viewport_height_px(),
                );
                let Some(target) = layout.children.iter().find(|child| {
                    matches!(
                        child.lane,
                        Some(
                            TeamWorkLane::Active
                                | TeamWorkLane::Attention
                                | TeamWorkLane::Problem
                        )
                    ) && !child.rect.intersects(&viewport)
                }) else {
                    return;
                };
                self.camera.pan_by(
                    (viewport.center_x() - target.rect.center_x())
                        * self.camera.zoom,
                    (viewport.center_y() - target.rect.center_y())
                        * self.camera.zoom,
                );
            } else {
                self.camera.fit_to_rect(
                    bounds.expand(24.0),
                    self.viewport_width_px(),
                    self.viewport_height_px(),
                    true,
                );
            }
            cx.emit(TeamCanvasEvent::LocateOffscreenActivity);
            cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
            cx.notify();
        }
    }

    /// Closes the read-only member detail view while keeping camera, selection,
    /// and idle-group expansion intact.
    pub fn close_detail(&mut self, cx: &mut Context<'_, Self>) {
        if self.detail_open.take().is_some() {
            cx.notify();
        }
    }

    /// Computes the current tree layout at the latest measured container width.
    #[must_use]
    pub fn current_layout(&self) -> Option<TeamTreeLayout> {
        let scene = self.scene.as_ref()?;
        let projected =
            self.project(scene, self.idle_expanded, &self.prev_member_order);
        Some(compute_tree_layout(&projected, self.container_width_px))
    }

    /// Performs screen-space hit-testing using the exact rendering transform.
    #[must_use]
    pub fn hit_test_at(&self, cursor: CanvasPoint) -> Option<TeamNodeId> {
        let layout = self.current_layout()?;
        hit_test_screen(&layout, &self.camera, cursor, self.viewport_origin())
    }

    pub(in crate::team) fn select_root(
        &mut self,
        event: &ClickEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.consume_click_allowed(event) {
            return;
        }
        self.selected = Some(TeamNodeId::Root);
        self.selected_folded_member = None;
        self.detail_open = None;
        cx.emit(TeamCanvasEvent::SelectRoot);
        cx.notify();
    }

    pub(in crate::team) fn select_member(
        &mut self,
        key: WorkKey,
        detail_available: bool,
        event: &ClickEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.consume_click_allowed(event) {
            return;
        }
        self.selected = Some(TeamNodeId::Member(key.clone()));
        self.selected_folded_member = None;
        cx.emit(TeamCanvasEvent::SelectMember(key.clone()));
        if detail_available {
            self.detail_open = Some(key.clone());
            cx.emit(TeamCanvasEvent::OpenMemberDetail(key));
        } else {
            self.detail_open = None;
        }
        cx.notify();
    }

    pub(in crate::team) fn activate_idle_cluster(
        &mut self,
        event: &ClickEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.consume_click_allowed(event) {
            return;
        }
        self.toggle_idle_group(cx);
    }

    pub(in crate::team) fn lane_fallback_label(
        &self,
        lane: TeamWorkLane,
    ) -> &str {
        match lane {
            TeamWorkLane::Attention => &self.labels.state_attention,
            TeamWorkLane::Problem => &self.labels.state_problem,
            TeamWorkLane::Active => &self.labels.state_active,
            TeamWorkLane::Idle => &self.labels.state_idle,
            TeamWorkLane::History => &self.labels.state_history,
        }
    }

    fn clear_transient_view_state(&mut self) {
        self.idle_expanded = false;
        self.selected = None;
        self.selected_folded_member = None;
        self.detail_open = None;
        self.drag_state = None;
        self.suppress_next_click = false;
        self.prev_member_order.clear();
        self.camera.reset();
        self.last_cull_stats = CanvasCullStats::default();
    }

    fn reconcile_selection_after_update(
        &mut self,
        scene: &TeamCanvasScene,
        projected: &ProjectedScene,
    ) {
        if let Some(detail_key) = self.detail_open.clone()
            && !scene.members.iter().any(|member| {
                member.key == detail_key && member.detail_available
            })
        {
            self.detail_open = None;
        }
        self.reconcile_folded_selection(projected);
    }

    fn reconcile_folded_selection(&mut self, projected: &ProjectedScene) {
        let member_exists =
            |key: &WorkKey| projected.member_order.contains(key);
        if let Some(folded_key) = self.selected_folded_member.clone() {
            if !member_exists(&folded_key) {
                self.selected_folded_member = None;
                if self.selected == Some(TeamNodeId::IdleCluster) {
                    self.selected = None;
                }
            } else if projected
                .visible_members
                .iter()
                .any(|m| m.node.key == folded_key)
            {
                self.selected = Some(TeamNodeId::Member(folded_key));
                self.selected_folded_member = None;
            }
        }
        match self.selected.clone() {
            Some(TeamNodeId::Member(key)) => {
                if !member_exists(&key) {
                    self.selected = None;
                } else if !self.idle_expanded
                    && projected.folded_idle.iter().any(|m| m.node.key == key)
                {
                    self.selected_folded_member = Some(key);
                    self.selected = Some(TeamNodeId::IdleCluster);
                }
            }
            Some(TeamNodeId::IdleCluster)
                if projected.folded_idle.is_empty() =>
            {
                self.selected = None;
            }
            _ => {}
        }
    }

    pub(in crate::team) fn viewport_origin(&self) -> CanvasPoint {
        CanvasPoint::new(
            f32::from(self.viewport_bounds.origin.x),
            f32::from(self.viewport_bounds.origin.y),
        )
    }

    fn viewport_width_px(&self) -> f32 {
        f32::from(self.viewport_bounds.size.width)
            .max(self.container_width_px)
            .max(160.0)
    }

    fn viewport_height_px(&self) -> f32 {
        f32::from(self.viewport_bounds.size.height).max(160.0)
    }

    fn consume_click_allowed(&mut self, event: &ClickEvent) -> bool {
        if event.is_keyboard() {
            self.suppress_next_click = false;
            return true;
        }
        if self.suppress_next_click {
            self.suppress_next_click = false;
            false
        } else {
            true
        }
    }
}

impl Render for TeamCanvasView {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let Some(scene) = self.scene.clone() else {
            self.last_cull_stats = CanvasCullStats::default();
            return div()
                .id("team-canvas-root")
                .debug_selector(|| "team-canvas-empty".to_owned())
                .size_full()
                .bg(t.canvas())
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .child(theme::EmptyState::new(
                    self.labels.empty_hidden_title.clone(),
                    self.labels.empty_hidden_body.clone(),
                ))
                .into_any_element();
        };

        let projected =
            self.project(&scene, self.idle_expanded, &self.prev_member_order);
        if projected.stage == TeamStageKind::Hidden {
            self.last_cull_stats = CanvasCullStats::default();
            return div()
                .id("team-canvas-root")
                .debug_selector(|| "team-canvas-hidden".to_owned())
                .size_full()
                .bg(t.canvas())
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .child(theme::EmptyState::new(
                    self.labels.empty_hidden_title.clone(),
                    self.labels.empty_hidden_body.clone(),
                ))
                .into_any_element();
        }

        let detail_member = self.detail_open.as_ref().and_then(|key| {
            scene
                .members
                .iter()
                .find(|member| &member.key == key && member.detail_available)
        });

        let mut root = div()
            .id("team-canvas-root")
            .debug_selector(|| "team-canvas-root".to_owned())
            .size_full()
            .bg(t.canvas())
            .flex()
            .flex_col();

        if projected.should_draw_tree {
            let layout =
                compute_tree_layout(&projected, self.container_width_px);
            let vis = compute_visibility_plan(
                &layout,
                &self.camera,
                self.viewport_width_px(),
                self.viewport_height_px(),
            );
            self.last_cull_stats = CanvasCullStats {
                total_nodes: layout.children.len()
                    + usize::from(layout.root.is_some()),
                rendered_nodes: vis.visible_child_indices.len()
                    + usize::from(vis.show_root),
                total_edges: layout.edges.len(),
                rendered_edges: vis.visible_edge_indices.len(),
                offscreen_active_count: vis.offscreen_active_count,
            };
            root = root
                .child(self.render_toolbar(
                    &scene,
                    &projected,
                    vis.offscreen_active_count,
                    cx,
                ))
                .child(theme::h_divider())
                .child(self.render_tree_viewport(
                    &scene, &projected, &layout, &vis, cx,
                ));
            if !scene.task.results.is_empty() {
                root = root
                    .child(theme::h_divider())
                    .child(self.render_results_strip(&scene.task.results));
            }
            if !scene.task.unassigned_works.is_empty() {
                root = root.child(theme::h_divider()).child(
                    self.render_unassigned_works_strip(
                        &scene.task.unassigned_works,
                    ),
                );
            }
        } else {
            self.last_cull_stats = CanvasCullStats::default();
            root = root
                .child(self.render_toolbar(&scene, &projected, 0, cx))
                .child(theme::h_divider())
                .child(self.render_zero_member_stage(&scene, &projected));
        }

        if let Some(member) = detail_member {
            root = root
                .child(theme::h_divider())
                .child(self.render_detail_strip(member, cx));
        }

        root.into_any_element()
    }
}
