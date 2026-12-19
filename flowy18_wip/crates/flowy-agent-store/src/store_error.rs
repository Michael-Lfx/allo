//! Structured error types for `flowy-agent-store` persistence and contracts.

use std::io;

use rusqlite::ErrorCode;
use thiserror::Error;

/// Unified result alias for `flowy-agent-store` operations.
pub type StoreResult<T> = Result<T, StoreError>;

/// Structured errors returned by storage, contract validation, and runtime APIs.
#[derive(Debug, Error)]
pub enum StoreError {
    /// `SQLite` remained busy beyond the configured `busy_timeout`.
    #[error("sqlite database busy timeout exceeded")]
    BusyTimeout,

    /// Invalid plan contents or page request. Never echo user-supplied text.
    #[error("invalid router task: {0}")]
    InvalidRouterTask(&'static str),

    /// The requested goal or plan is unavailable in this scope.
    #[error("router task or plan not found")]
    RouterTaskNotFound,

    /// A replay, edit or cursor conflicts with the persisted plan.
    #[error("router task conflict")]
    RouterTaskConflict,

    /// The bounded pending work queue has reached its capacity limit.
    #[error("work queue is full (limit: {limit})")]
    QueueFull { limit: usize },

    /// An approval ticket ID was not found in persistent storage.
    #[error("approval ticket not found: {ticket_id}")]
    TicketNotFound { ticket_id: String },

    /// An approval ticket has already been consumed and cannot be replayed.
    #[error("approval ticket already consumed: {ticket_id}")]
    TicketConsumed { ticket_id: String },

    /// An approval ticket expired according to the monotonic clock.
    #[error("approval ticket expired: {ticket_id}")]
    TicketExpired { ticket_id: String },

    /// An approval ticket was issued in a previous process boot and invalidated.
    #[error("approval ticket invalidated across restart: {ticket_id}")]
    TicketInvalidatedByRestart { ticket_id: String },

    /// A CAS write would exceed the usable quota budget (excluding rollback reserve).
    #[error(
        "storage quota exceeded (requested {requested_bytes} bytes, available {available_bytes} bytes)"
    )]
    QuotaExceeded {
        requested_bytes: u64,
        available_bytes: u64,
    },

    /// A single task reached its hard mutation WAL entry ceiling.
    #[error("mutation WAL cap reached for task {task_id} (limit: {limit})")]
    WalCapReached { task_id: String, limit: u64 },

    /// A mutation WAL append violated strict monotonic sequence ordering.
    #[error(
        "mutation WAL sequence conflict for task {task_id}: expected {expected_next}, got {got}"
    )]
    WalSequenceConflict {
        task_id: String,
        expected_next: u64,
        got: u64,
    },

    /// Database schema requires a newer reader version than this binary supports.
    #[error(
        "database requires reader version >= {db_min_reader_version}, current reader is {reader_version}"
    )]
    SchemaMismatch {
        db_min_reader_version: u32,
        reader_version: u32,
    },

    /// A strongly typed identifier or digest failed validation.
    #[error("invalid {kind}: {reason}")]
    InvalidIdentifier { kind: &'static str, reason: String },

    /// A capability token root path failed safety validation.
    #[error("invalid capability path: {reason}")]
    InvalidCapabilityPath { reason: String },

    /// A CAS object on disk failed non-following integrity or safety validation.
    #[error("CAS integrity check failed for {digest}: {reason}")]
    CasIntegrityFailed { digest: String, reason: String },

    /// A session JSONL log contains corruption before the trailing line.
    #[error("corrupted session jsonl at line {line}: {reason}")]
    CorruptedSessionLog { line: usize, reason: String },

    /// Underlying filesystem I/O failure.
    #[error("filesystem I/O error: {0}")]
    Io(#[from] io::Error),

    /// JSON serialization or deserialization failure.
    #[error("json codec error: {0}")]
    Json(#[from] serde_json::Error),

    /// Underlying `rusqlite` failure.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl StoreError {
    /// Converts a `rusqlite::Error`, normalizing busy/locked failures into [`Self::BusyTimeout`].
    pub const fn is_busy_sqlite(err: &rusqlite::Error) -> bool {
        matches!(
            err,
            rusqlite::Error::SqliteFailure(ffi, _)
                if matches!(ffi.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        )
    }

    /// Maps a `rusqlite::Error` into [`Self::BusyTimeout`] when busy/locked, or [`Self::Sqlite`] otherwise.
    pub fn from_sqlite(err: rusqlite::Error) -> Self {
        if Self::is_busy_sqlite(&err) {
            Self::BusyTimeout
        } else {
            Self::Sqlite(err)
        }
    }
}
