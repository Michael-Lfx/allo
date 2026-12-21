//! Reusable native GPUI team collaboration canvas (R8 A2).
//!
//! Strictly read-only component layer: consumes pre-authorized, pre-sanitized
//! host scenes and emits only read-only selection, detail, idle-group, camera,
//! and local off-screen locate events. Never touches `StudioPanel`, `AgentHandle`,
//! composer drafts, disk storage, or business submission flows.

mod canvas_view;
mod edge_layer;
mod layout;
mod lifecycle;
mod node_cards;
mod scene;
mod summary_strips;
mod viewport;

#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod tests;

pub use canvas_view::{CanvasCullStats, TeamCanvasView};
pub use layout::{
    CanvasPoint, CanvasRect, CanvasVisibilityPlan, CubicBezierSegment,
    PlacedTreeNode, TeamCanvasCamera, TeamEdgeGeometry, TeamNodeId,
    TeamTreeLayout, column_capacity, compute_card_width, compute_tree_layout,
    compute_visibility_plan, hit_test_screen, preserve_manual_camera,
};
pub use lifecycle::{
    OwnerLifecycleOp, SceneApplyOutcome, SceneLifecycleGuard,
    SnapshotOwnerState,
};
pub use scene::{
    ProjectTag, ProjectedMember, ProjectedScene, ResultAvailability,
    TaskAcceptanceState, TaskKey, TeamBackgroundJobSummary, TeamCanvasLabels,
    TeamCanvasScene, TeamEphemeralAssistSummary, TeamMemberNode,
    TeamResultItem, TeamResultKind, TeamStageKind, TeamTaskSummary,
    TeamVisibilityScope, TeamWorkLane, WorkKey, classify_work_state,
    is_executing_state, project_scene,
};

/// Strictly read-only events emitted by [`TeamCanvasView`].
///
/// By construction, no variant can switch the main conversation, mutate the
/// composer draft/target, send a message, approve a card, or launch an assist.
#[derive(Clone, Debug, PartialEq)]
pub enum TeamCanvasEvent {
    SelectRoot,
    SelectMember(WorkKey),
    OpenMemberDetail(WorkKey),
    ToggleIdleGroup { expanded: bool },
    CameraChanged(TeamCanvasCamera),
    LocateOffscreenActivity,
}
