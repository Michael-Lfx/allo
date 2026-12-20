//! Public wire and host-boundary DTOs exported by `flowy_agent::handle`.
//!
//! Owns stable request/response/status contracts consumed by `flowy-studio` and
//! `flowy-app`; contains no runtime state, storage access, or mutex logic.

use std::path::PathBuf;

use flowy_agent_core::{
    PermissionMode, ReceiptState, RequiredDeliverable, SubmissionOutcome,
};

use super::{ChatHistoryAnchor, ChatHistoryRowKind, ChildWorkState};

#[derive(Clone, Debug)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub project_id: Option<String>,
    /// External local folder explicitly bound to this session. Always `None`
    /// for managed `SessionOrigin::Home` sandboxes.
    pub workspace_root: Option<PathBuf>,
    pub pinned: bool,
    pub archived: bool,
    /// Last persisted user choice. Cold start keeps this for history while
    /// [`Self::effective_permission_mode`] stays `Auto`.
    pub permission_mode: PermissionMode,
    /// Process-local mode that badges and tool checks actually read.
    pub effective_permission_mode: PermissionMode,
}

/// One scored match returned by [`super::AgentHandle::search_sessions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: String,
    pub project_id: Option<String>,
    /// External local folder explicitly bound to this session, if any.
    pub workspace_root: Option<PathBuf>,
    pub updated_at: u64,
    pub pinned: bool,
    pub archived: bool,
    pub snippet: Option<String>,
    pub score: u32,
}

/// Separate work- and message-level matches returned by
/// [`super::AgentHandle::search_precise`] without collapsing distinct targets
/// onto their `root_session_id`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreciseSearchResults {
    pub works: Vec<WorkSearchHit>,
    pub messages: Vec<MessageSearchHit>,
}

/// Cumulative search workload counters captured by [`super::AgentHandle`] for
/// latency diagnostics, regression assertions, and `VERIFY.md` benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStatsSnapshot {
    pub precise_calls: u64,
    pub session_calls: u64,
    pub deletion_plan_fs_checks: u64,
    pub workers_materialized: u64,
    pub lines_scanned: u64,
}

/// One scored child-Worker match returned by
/// [`super::AgentHandle::search_precise`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkSearchHit {
    pub work_id: String,
    pub root_session_id: String,
    pub title: String,
    pub state: ChildWorkState,
    pub updated_at: u64,
    /// Explicitly bound external workspace root, never an internal `Home`
    /// sandbox path.
    pub workspace_root: Option<PathBuf>,
    pub snippet: Option<String>,
    pub score: u32,
}

/// One scored message-row match returned by
/// [`super::AgentHandle::search_precise`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageSearchHit {
    pub session_id: String,
    pub root_session_id: String,
    pub work_id: Option<String>,
    pub session_title: String,
    pub message_id: String,
    pub row_kind: ChatHistoryRowKind,
    pub turn_index: usize,
    pub anchor: ChatHistoryAnchor,
    pub in_folded_section: bool,
    pub fold_boundary_id: Option<String>,
    pub updated_at: u64,
    pub snippet: String,
    pub score: u32,
}

/// Resolution status of the single persistent personal-space primary Router.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrimaryRouterStatus {
    Unbound,
    Bound {
        router_id: String,
    },
    /// Two or more legacy non-Worker roots exist without a primary binding.
    /// They are preserved untouched (never spliced, deleted, or silently claimed).
    LegacyMultiRoot {
        root_ids: Vec<String>,
    },
}

/// Reason a queued durable Router follow-up cannot auto-dispatch until the user
/// explicitly reconfirms its workspace/Home scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowupScopeBlockReason {
    /// Legacy queued record lacked persisted scope metadata (`turn_scope: None`
    /// or `SessionOrigin::Unknown`).
    MissingScope,
    /// Target workspace directory moved, was deleted, became an unsafe
    /// symlink/reparse point, or lost read permissions.
    WorkspaceUnavailable,
}

impl FollowupScopeBlockReason {
    #[must_use]
    pub const fn notice_key(self) -> &'static str {
        match self {
            Self::MissingScope | Self::WorkspaceUnavailable => {
                "project.folder_unavailable"
            }
        }
    }
}

/// Live verification status of one queued [`flowy_agent_core::PendingRouterFollowup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowupScopeStatus {
    Verified,
    NeedsReconfirmation { reason: FollowupScopeBlockReason },
}

/// One durable section-fold boundary ending inclusively at `end_turn_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldBoundary {
    pub end_turn_id: String,
    pub end_turn_index: usize,
    pub created_at_ms: u64,
}

/// Fold intent registered while the Router's own user turn is still streaming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingFoldIntent {
    pub target_turn_id: String,
    pub target_turn_index: usize,
    pub requested_at_ms: u64,
}

/// Terminal disposition of a previously recorded [`PendingFoldIntent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingFoldResolution {
    Folded { target_turn_id: String },
    Cancelled { target_turn_id: String },
    Failed { target_turn_id: String },
    Missing { target_turn_id: String },
}

/// Read-only snapshot of a Router conversation's durable fold boundaries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldState {
    pub boundaries: Vec<FoldBoundary>,
    pub pending: Option<PendingFoldIntent>,
    pub last_resolution: Option<PendingFoldResolution>,
    pub can_fold: bool,
}

/// Outcome of calling [`super::AgentHandle::request_fold_section`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoldSectionOutcome {
    Folded { boundary: FoldBoundary },
    ScheduledForActiveTurn { intent: PendingFoldIntent },
    EmptySection,
}

#[derive(Clone, Debug)]
pub enum AgentUpdate {
    Initialized,
    Sessions,
    Skills,
    Artifacts,
    Session {
        id: String,
    },
    /// A live turn parked a card. Restoring history does not raise this event.
    PendingCardRaised {
        session_id: String,
        card_id: String,
    },
    /// Lifecycle transition for one durable acceptance receipt.
    Receipt {
        id: String,
        state: ReceiptState,
    },
    /// The session index could not be loaded or saved.
    StorageError,
    /// A conversation (or one of its Workers) settled with a completed turn.
    SessionResultSettled {
        session_id: String,
    },
}

/// Explicit target for host-level task cancellation, decoupled from UI focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskTarget {
    Session(String),
    Receipt(String),
}

/// Outcome of requesting cancellation on a [`TaskTarget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    AlreadySettled,
    FinalizingNotCancellable,
}

/// User selection submitted to resolve a persisted [`flowy_agent_core::PendingCard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardSelection {
    Disambiguate {
        object_ids: Vec<String>,
    },
    ApproveTool {
        args_hash: String,
    },
    DenyTool {
        reason: Option<String>,
    },
    ApproveScope {
        ticket_id: String,
    },
    DenyScope {
        ticket_id: String,
        reason: Option<String>,
    },
}

/// Structured card-level user actions executed exclusively by the host kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardAction {
    OverrideDeliver {
        session_id: String,
        report_id: String,
        artifact_path: String,
    },
    RetryDelivery {
        session_id: String,
        submission_id: Option<String>,
    },
    RetryDeadReceipt {
        receipt_id: String,
    },
    ResolveCard {
        session_id: String,
        card_id: String,
        selection: CardSelection,
    },
    DismissAttention {
        session_id: String,
        event_key: String,
    },
}

/// Result of applying one [`CardAction`] inside the host kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardActionOutcome {
    ArtifactDelivered { artifact_id: String },
    DeliveryRetried,
    ReceiptRequeued { receipt_id: String },
    CardResolved { card_id: String, resumed: bool },
    AttentionDismissed { event_key: String, changed: bool },
}

/// One accepted receipt claimed by `run_accepted_once`.
#[derive(Clone, Debug)]
pub struct AcceptedRun {
    pub receipt_id: String,
    pub attempt_id: String,
    pub session_id: String,
    pub submission: u128,
}

/// Cancellable foreground, background Worker, or queued task inside one conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopTarget {
    pub target: TaskTarget,
    pub label: String,
    pub status_key: &'static str,
    pub stopping: bool,
    pub is_root: bool,
}

/// Unified host status for one work item (queried by `receipt_id` or
/// `submission_id`), reconciling requirements, outcome, and visible artifacts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkStatus {
    pub work_id: String,
    pub session_id: Option<String>,
    pub submission_id: Option<String>,
    pub contract_revision: Option<u32>,
    pub receipt_state: Option<ReceiptState>,
    pub outcome: Option<SubmissionOutcome>,
    pub required_items: Vec<RequiredDeliverable>,
    pub delivered_artifact_ids: Vec<String>,
    pub missing_items: Vec<String>,
}

/// Read-only in-memory projection of one tool invocation recorded in a
/// session's message history, pairing raw model JSON arguments with its
/// matching tool result (when settled).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInvocationRecord {
    pub turn_index: usize,
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments_json: String,
    pub output: Option<String>,
    pub is_error: bool,
}

/// Latest provider-reported prompt context usage for a single session
/// (`OTel` inclusive `total_input_tokens` plus output and cache breakdown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedContextUsage {
    pub total_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}
