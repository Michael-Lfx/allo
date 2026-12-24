//! Typed records and request contracts for Schema v8 unified intake,
//! external operation reconciliation, and durable stop scopes.

use serde::{Deserialize, Serialize};

use super::super::host_execution_lock::HostExecutionLeaseRow;
use crate::ids::{
    AssignmentId, AttemptId, BoardTaskId, ContentDigest, OperationKey,
    ReceiptId, SessionId, WorkSlotId,
};
use crate::store_error::{StoreError, StoreResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntakeKind {
    UserInput,
    Work,
}

impl IntakeKind {
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::UserInput => "user_input",
            Self::Work => "work",
        }
    }

    pub fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "user_input" => Ok(Self::UserInput),
            "work" => Ok(Self::Work),
            other => Err(StoreError::InvalidIdentifier {
                kind: "IntakeKind",
                reason: format!("unknown intake kind '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntakeStatus {
    Prepared,
    Queued,
    Claimed,
    Running,
    Completed,
    Failed,
    Cancelled,
    Dead,
    NeedsVerification,
}

impl IntakeStatus {
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Queued => "queued",
            Self::Claimed => "claimed",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Dead => "dead",
            Self::NeedsVerification => "needs_verification",
        }
    }

    pub fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "queued" => Ok(Self::Queued),
            "claimed" => Ok(Self::Claimed),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "dead" => Ok(Self::Dead),
            "needs_verification" => Ok(Self::NeedsVerification),
            other => Err(StoreError::InvalidIdentifier {
                kind: "IntakeStatus",
                reason: format!("unknown intake status '{other}'"),
            }),
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Cancelled
                | Self::Dead
                | Self::NeedsVerification
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalOpState {
    Intent,
    Succeeded,
    Failed,
    Unknown,
    ConfirmedNotApplied,
}

impl ExternalOpState {
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Intent => "intent",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::ConfirmedNotApplied => "confirmed_not_applied",
        }
    }

    pub fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "intent" => Ok(Self::Intent),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "unknown" => Ok(Self::Unknown),
            "confirmed_not_applied" => Ok(Self::ConfirmedNotApplied),
            other => Err(StoreError::InvalidIdentifier {
                kind: "ExternalOpState",
                reason: format!("unknown external op state '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeDraft {
    pub receipt_id: ReceiptId,
    pub kind: IntakeKind,
    pub root_session_id: String,
    pub scope_key: String,
    pub request_key: String,
    pub payload_body: String,
    pub board_task_id: Option<BoardTaskId>,
    pub assignment_id: Option<AssignmentId>,
    pub operation_key: Option<OperationKey>,
    pub goal_rev: u64,
    pub priority: i32,
    pub session_id: Option<SessionId>,
    pub initial_status: IntakeStatus,
    pub available_at_ms: i64,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeRecord {
    pub receipt_id: ReceiptId,
    pub kind: IntakeKind,
    pub root_session_id: String,
    pub scope_key: String,
    pub request_key: String,
    pub payload_digest: ContentDigest,
    pub board_task_id: Option<BoardTaskId>,
    pub assignment_id: Option<AssignmentId>,
    pub operation_key: Option<OperationKey>,
    pub goal_rev: u64,
    pub auth_epoch: u64,
    pub stop_epoch: u64,
    pub priority: i32,
    pub status: IntakeStatus,
    pub assigned_slot: Option<WorkSlotId>,
    pub session_id: Option<SessionId>,
    pub attempt_id: Option<AttemptId>,
    pub submission_id: Option<String>,
    pub lease_until_ms: Option<i64>,
    pub available_at_ms: i64,
    pub attempts: u32,
    pub delivery_path: Option<String>,
    pub delivery_sha256: Option<ContentDigest>,
    pub error_summary: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl IntakeRecord {
    /// Returns `true` when this row belongs to the legacy low-level
    /// `work_queue` compatibility scope rather than a real session/project scope.
    #[must_use]
    pub fn is_legacy_work_scope(&self) -> bool {
        self.scope_key == super::LEGACY_SCOPE
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcceptOutcome {
    Accepted(IntakeRecord),
    Replayed(IntakeRecord),
}

impl AcceptOutcome {
    pub const fn record(&self) -> &IntakeRecord {
        match self {
            Self::Accepted(rec) | Self::Replayed(rec) => rec,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeClaimRequest {
    pub receipt_id: ReceiptId,
    pub submission_id: Option<String>,
    pub slot: Option<WorkSlotId>,
    pub session_id: Option<SessionId>,
    pub lease_until_ms: i64,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntakeClaimOutcome {
    Claimed(Box<IntakeRecord>),
    NotClaimable { reason: &'static str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeLeaseRenewRequest {
    pub receipt_id: ReceiptId,
    pub attempt_id: AttemptId,
    pub goal_rev: u64,
    pub auth_epoch: u64,
    pub stop_epoch: u64,
    pub lease_until_ms: i64,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeSettleRequest {
    pub receipt_id: ReceiptId,
    pub attempt_id: AttemptId,
    pub goal_rev: u64,
    pub auth_epoch: u64,
    pub stop_epoch: u64,
    pub terminal_status: IntakeStatus,
    pub delivery_path: Option<String>,
    pub delivery_sha256: Option<ContentDigest>,
    pub error_summary: Option<String>,
    pub followup_key: Option<String>,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalOpIntentDraft {
    pub op_key: OperationKey,
    pub receipt_id: ReceiptId,
    pub assignment_id: Option<AssignmentId>,
    pub attempt_id: AttemptId,
    pub action_kind: String,
    pub target_summary: String,
    pub args_digest: ContentDigest,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalOpRecord {
    pub op_key: OperationKey,
    pub receipt_id: ReceiptId,
    pub assignment_id: Option<AssignmentId>,
    pub attempt_id: AttemptId,
    pub action_kind: String,
    pub target_summary: String,
    pub args_digest: ContentDigest,
    pub state: ExternalOpState,
    pub remote_id: Option<String>,
    pub reconciliation_evidence: Option<String>,
    pub recorded_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionControlRecord {
    pub root_session_id: String,
    pub scope_key: String,
    pub stop_epoch: u64,
    pub auth_epoch: u64,
    pub last_stop_at_ms: Option<i64>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopScopeReport {
    pub root_session_id: String,
    pub scope_key: String,
    pub new_stop_epoch: u64,
    pub cancelled_intake_count: usize,
    pub cancelled_assignment_count: usize,
    pub cancelled_work_queue_count: usize,
    pub preserved_unresolved_ops: usize,
    pub visible_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartIntakeSnapshot {
    pub active_or_pending: Vec<IntakeRecord>,
    pub expired_leases: Vec<IntakeRecord>,
    pub unresolved_external_ops: Vec<ExternalOpRecord>,
    pub control_states: Vec<SessionControlRecord>,
    pub host_lease: Option<HostExecutionLeaseRow>,
    pub visible_revision: u64,
}
