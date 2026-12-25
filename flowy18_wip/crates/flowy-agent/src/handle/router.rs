//! Session-level lightweight Router facade, child Work summaries, ownership
//! validation, idempotent dispatch, and bounded read-only status header.

use std::path::PathBuf;

use flowy_agent_core::{
    AttachmentReference, BranchHeartbeat, ContextReference, PendingCard,
    SessionOrigin, SessionRole, SkillInvocationRef, StopHandoffManifest,
    TrackedObject, WorkAccessMode, WorkDependencySpec,
};
use serde::{Deserialize, Serialize};

use super::TurnStatus;

mod artifact_read;
mod card_routing;
mod child_projection;
mod dispatch_execution;
mod dispatch_planner;
mod dispatch_tool;
mod fast_lane;
#[cfg(test)]
mod fix01_cross_project_context_tests;
pub(super) mod history;
#[cfg(test)]
mod history_tests;
mod managed_plan;
mod ownership_guard;
#[cfg(test)]
mod r07_fold_loopback_tests;
mod retry_attachments;
#[cfg(test)]
mod router_tests;
mod schedule_plan;
pub(super) mod space_state;
#[cfg(test)]
mod space_state_tests;
mod status_query_tool;

pub(super) use self::card_routing::build_router_pre_tool_hook;
pub(super) use self::child_projection::{
    ChildLiveView, build_child_works_from_records,
    live_lines_verification_passed,
};
pub(super) use self::dispatch_planner::{
    dispatch_fingerprint, receipt_has_tool_goal, recover_goal_steps,
    single_step_gap,
};
#[cfg(test)]
pub(super) use self::dispatch_tool::{
    dispatch_work_tool, dispatch_work_tool_bound,
};
#[cfg(test)]
pub(super) use self::fast_lane::router_tool_registry;
pub(super) use self::fast_lane::{
    build_announcement_pre_tool_hook, build_router_dynamic_context_tail,
    build_router_system_prompt, normalize_router_provider_hint,
    router_tool_registry_for_scope,
};
pub(super) use self::managed_plan::collect_router_inspect_scope;
pub use self::managed_plan::{
    ManagedPlanWriteReceipt, guard_dispatch_directory_hijack,
    issue_router_managed_plan_write, write_managed_plan,
};
pub(super) use self::ownership_guard::{
    resolve_candidate_workspace_root, verify_child_ownership,
};

/// Structured result returned by `dispatch_work` and `revise_work`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchWorkResult {
    pub work_id: String,
    pub receipt_id: String,
    pub status: String,
    pub access_mode: WorkAccessMode,
    pub deduplicated: bool,
}

/// Structured result returned by `stop_router_reply` and `cancel_work`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopWorkResult {
    pub work_id: String,
    pub outcome: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancelled_receipt_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_artifact_ids: Vec<String>,
}

/// Lifecycle state of one child Worker (or folded root task) in [`ChildWorkSummary`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChildWorkState {
    Running,
    Verifying,
    Stopping,
    AwaitingApproval,
    NeedsVerification,
    Retrying,
    Queued,
    Failed,
    Stopped,
    Partial,
    Delivered,
    Completed,
    #[default]
    Idle,
}

impl ChildWorkState {
    /// Canonical `snake_case` wire and diagnostic name for this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Stopping => "stopping",
            Self::AwaitingApproval => "awaiting_approval",
            Self::NeedsVerification => "needs_verification",
            Self::Retrying => "retrying",
            Self::Queued => "queued",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Partial => "partial",
            Self::Delivered => "delivered",
            Self::Completed => "completed",
            Self::Idle => "idle",
        }
    }
}

/// Authoritative host summary of one Worker child session owned by a Router.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildWorkSummary {
    pub work_id: String,
    pub root_session_id: String,
    pub title: String,
    pub access_mode: WorkAccessMode,
    pub origin: SessionOrigin,
    pub workspace_root: Option<PathBuf>,
    pub state: ChildWorkState,
    pub turn_status: TurnStatus,
    pub contract_revision: Option<u32>,
    pub heartbeat: Option<BranchHeartbeat>,
    pub pending_cards: Vec<PendingCard>,
    pub delivered_artifact_ids: Vec<String>,
    pub verified_passed: bool,
    pub missing_items: Vec<String>,
    pub objects: Vec<TrackedObject>,
    pub last_stop_handoff: Option<StopHandoffManifest>,
    pub updated_at: u64,
}

/// Pending interactive card routed to a root conversation (either owned by the
/// Router itself or surfaced from one of its child Workers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedPendingCard {
    pub root_session_id: String,
    pub owner_session_id: String,
    pub owner_role: SessionRole,
    pub card: PendingCard,
}

/// Parsed request handed from the `dispatch_work` tool to [`AgentRuntime`].
#[derive(Clone, Debug)]
pub(super) struct DispatchWorkRequest {
    /// An input requirement, never authority to open a directory.
    pub(super) requires_existing_project: bool,
    pub(super) title: Option<String>,
    pub(super) brief: String,
    pub(super) requested_mode: Option<WorkAccessMode>,
    pub(super) target_work_id: Option<String>,
    pub(super) target_object_ids: Vec<String>,
    pub(super) expected_files: Vec<String>,
    /// Tool whose successful result completes this task.
    pub(super) goal_capability: Option<String>,
    pub(super) request_id: Option<String>,
    pub(super) call_id: Option<String>,
    pub(super) caller_submission_id: Option<String>,
    pub(super) dependency: Option<WorkDependencySpec>,
    /// False when this worker is only a prerequisite of the user request.
    /// Omitted tool arguments default to true so a single-step dispatch stays one step.
    pub(super) completes_request: bool,
    pub(super) inherited_skills: Vec<SkillInvocationRef>,
    pub(super) context_references: Vec<ContextReference>,
    pub(super) authorized_attachments: Vec<AttachmentReference>,
    /// Host-only scope override for automation runs. Never populated from
    /// model tool arguments.
    pub(super) automation_turn_scope: Option<flowy_agent_core::TurnScope>,
    /// Host-only scope binding for ordinary model-initiated `dispatch_work`.
    pub(super) explicit_dispatch_turn_scope:
        Option<flowy_agent_core::TurnScope>,
}

impl Default for DispatchWorkRequest {
    fn default() -> Self {
        Self {
            requires_existing_project: false,
            title: None,
            brief: String::new(),
            requested_mode: None,
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            goal_capability: None,
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            dependency: None,
            completes_request: true,
            inherited_skills: Vec::new(),
            context_references: Vec::new(),
            authorized_attachments: Vec::new(),
            automation_turn_scope: None,
            explicit_dispatch_turn_scope: None,
        }
    }
}
