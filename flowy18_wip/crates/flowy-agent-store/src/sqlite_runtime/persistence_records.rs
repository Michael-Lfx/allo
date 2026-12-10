//! Persisted record models and row decoders for `flowy-agent-store` tables.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::capability::ActionReversibility;
use crate::ids::{
    BootId, ContentDigest, SessionId, TaskId, TaskScopeId, TicketId,
    VolumeFileId, WalSeq, WorkSlotId,
};
use crate::store_error::{StoreError, StoreResult};

/// Lifecycle state of a work item in `work_queue`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkQueueStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl WorkQueueStatus {
    pub(super) const fn as_db_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub(super) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(StoreError::InvalidIdentifier {
                kind: "WorkQueueStatus",
                reason: format!("unknown status '{other}'"),
            }),
        }
    }
}

/// Persisted work queue item managed by Router and background Work slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkQueueItem {
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub task_scope_id: Option<TaskScopeId>,
    pub status: WorkQueueStatus,
    pub priority: i32,
    pub assigned_slot: Option<WorkSlotId>,
    pub payload_json: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Resource kind for a persisted `TaskScope` (`fs` in Phase 1, `browser` reserved for Phase 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskResourceKind {
    Fs,
    Browser,
}

impl TaskResourceKind {
    pub(super) const fn as_db_str(self) -> &'static str {
        match self {
            Self::Fs => "fs",
            Self::Browser => "browser",
        }
    }

    pub(super) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "fs" => Ok(Self::Fs),
            "browser" => Ok(Self::Browser),
            other => Err(StoreError::InvalidIdentifier {
                kind: "TaskResourceKind",
                reason: format!("unknown resource_kind '{other}'"),
            }),
        }
    }
}

/// Persisted task workspace/resource scope binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskScopeRecord {
    pub scope_id: TaskScopeId,
    pub task_id: TaskId,
    pub resource_kind: TaskResourceKind,
    pub root_locator: String,
    pub members_json: String,
    pub created_at_ms: i64,
}

/// Lifecycle state of a single-use approval ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTicketStatus {
    Pending,
    Consumed,
    Expired,
    InvalidatedRestart,
}

impl ApprovalTicketStatus {
    pub(super) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "pending" => Ok(Self::Pending),
            "consumed" => Ok(Self::Consumed),
            "expired" => Ok(Self::Expired),
            "invalidated_restart" => Ok(Self::InvalidatedRestart),
            other => Err(StoreError::InvalidIdentifier {
                kind: "ApprovalTicketStatus",
                reason: format!("unknown ticket status '{other}'"),
            }),
        }
    }
}

/// Persisted monotonic approval ticket bound to one host boot epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalTicketRecord {
    pub ticket_id: TicketId,
    pub task_id: TaskId,
    pub action_kind: String,
    pub reversibility: ActionReversibility,
    pub boot_id: BootId,
    pub issued_mono_ms: u64,
    pub expires_mono_ms: u64,
    pub status: ApprovalTicketStatus,
    pub consumed_at_mono_ms: Option<u64>,
}

/// Outcome of attempting to consume an approval ticket inside [`super::ShortWriteTx`].
///
/// Returning a typed outcome instead of `Err` lets the surrounding short transaction
/// commit terminal status transitions (`expired` / `invalidated_restart`) cleanly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalConsumeOutcome {
    Consumed(ApprovalTicketRecord),
    Expired,
    InvalidatedByRestart,
    AlreadyConsumed,
    NotFound,
}

/// Intent state of a mutation WAL record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalIntentState {
    Prepared,
    Committed,
    RolledBack,
    Failed,
}

impl WalIntentState {
    pub(super) const fn as_db_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Committed => "committed",
            Self::RolledBack => "rolled_back",
            Self::Failed => "failed",
        }
    }

    pub(super) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "committed" => Ok(Self::Committed),
            "rolled_back" => Ok(Self::RolledBack),
            "failed" => Ok(Self::Failed),
            other => Err(StoreError::InvalidIdentifier {
                kind: "WalIntentState",
                reason: format!("unknown wal intent state '{other}'"),
            }),
        }
    }
}

/// Persisted per-task mutation WAL record for CAS rollback and verification invalidation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationWalEntry {
    pub task_id: TaskId,
    pub wal_seq: WalSeq,
    pub target_path: String,
    pub before_sha256: Option<ContentDigest>,
    pub after_sha256: Option<ContentDigest>,
    pub intent_state: WalIntentState,
    pub volume_file_id: Option<VolumeFileId>,
    pub recorded_at_ms: i64,
}

/// Storage quota bucket distinguishing regular CAS objects from isolated rollback snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuotaReservationKind {
    /// Regular object charged against `total_limit_bytes - rollback_reserve_bytes`.
    Regular,
    /// Rollback-pinned snapshot charged against the isolated `rollback_reserve_bytes`.
    RollbackPinned,
}

pub(super) fn read_work_queue_row(
    row: &Row<'_>,
) -> rusqlite::Result<StoreResult<WorkQueueItem>> {
    let task_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let task_scope_id: Option<String> = row.get(2)?;
    let status: String = row.get(3)?;
    let priority: i32 = row.get(4)?;
    let assigned_slot: Option<i64> = row.get(5)?;
    let payload_json: String = row.get(6)?;
    let created_at_ms: i64 = row.get(7)?;
    let updated_at_ms: i64 = row.get(8)?;

    Ok((|| {
        Ok(WorkQueueItem {
            task_id: TaskId::new(task_id)?,
            session_id: SessionId::new(session_id)?,
            task_scope_id: task_scope_id.map(TaskScopeId::new).transpose()?,
            status: WorkQueueStatus::from_db_str(&status)?,
            priority,
            assigned_slot: assigned_slot
                .map(|slot| {
                    let slot_u8 = u8::try_from(slot).map_err(|_| {
                        StoreError::InvalidIdentifier {
                            kind: "WorkSlotId",
                            reason: format!("slot {slot} out of u8 range"),
                        }
                    })?;
                    WorkSlotId::new(slot_u8)
                })
                .transpose()?,
            payload_json,
            created_at_ms,
            updated_at_ms,
        })
    })())
}

pub(super) fn query_approval_ticket(
    conn: &Connection,
    ticket_id: &TicketId,
) -> StoreResult<Option<ApprovalTicketRecord>> {
    let row = conn
        .query_row(
            "SELECT ticket_id, task_id, action_kind, reversibility, boot_id,
                    issued_mono_ms, expires_mono_ms, status, consumed_at_mono_ms
             FROM approval_tickets WHERE ticket_id = ?1",
            params![ticket_id.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                ))
            },
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    row.map(
        |(
            ticket_id,
            task_id,
            action_kind,
            reversibility_raw,
            boot_id,
            issued_mono_ms,
            expires_mono_ms,
            status,
            consumed_at_mono_ms,
        )| {
            let reversibility =
                ActionReversibility::from_db_str(&reversibility_raw)?;
            Ok(ApprovalTicketRecord {
                ticket_id: TicketId::new(ticket_id)?,
                task_id: TaskId::new(task_id)?,
                action_kind,
                reversibility,
                boot_id: BootId::new(boot_id)?,
                issued_mono_ms: issued_mono_ms.max(0) as u64,
                expires_mono_ms: expires_mono_ms.max(0) as u64,
                status: ApprovalTicketStatus::from_db_str(&status)?,
                consumed_at_mono_ms: consumed_at_mono_ms
                    .map(|val| val.max(0) as u64),
            })
        },
    )
    .transpose()
}
