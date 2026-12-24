//! Structured error types for `flowy-agent-store` persistence and contracts.

use std::io;
use std::path::Path;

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

    /// Underlying filesystem or `SQLite` page quota ran out of space.
    #[error("sqlite database or filesystem is full")]
    DiskFull,

    /// Database disappeared unexpectedly after initialization or while sidecars remain.
    #[error("unexpected missing database at '{path}': {reason}")]
    UnexpectedMissingDatabase { path: String, reason: String },

    /// Access to the database file, sidecar, or parent directory was denied by OS permissions.
    #[error("permission denied accessing '{path}': {reason}")]
    PermissionDenied { path: String, reason: String },

    /// Database file or sidecar failed header, regular-file, or integrity verification.
    #[error("corrupt or invalid sqlite database at '{path}': {reason}")]
    CorruptDatabase { path: String, reason: String },

    /// Database existence could not be determined safely due to a filesystem error.
    #[error("could not determine database existence at '{path}': {reason}")]
    ExistenceIndeterminate { path: String, reason: String },

    /// Another execution host already owns exclusive execution authority for this data root.
    #[error("execution host lock already held for '{path}'{}", holder.as_deref().map_or_else(String::new, |h| format!(" (holder: {h})")) )]
    HostExecutionLockHeld {
        path: String,
        holder: Option<String>,
    },

    /// A mutation requiring active execution host authority was attempted without a valid lease.
    #[error("execution authority required: {reason}")]
    ExecutionAuthorityRequired { reason: String },

    /// Same idempotency key was replayed with a different payload digest.
    #[error(
        "idempotency payload conflict for scope '{scope_key}' request '{request_key}'"
    )]
    PayloadConflict {
        scope_key: String,
        request_key: String,
    },

    /// Unified intake state transition violated lease, revision, epoch, or slot invariants.
    #[error("unified intake conflict: {reason}")]
    IntakeConflict { reason: String },

    /// External operation ledger transition violated reconciliation/idempotency invariants.
    #[error("invalid external operation state for '{op_key}': {reason}")]
    InvalidOperationState { op_key: String, reason: String },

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

    /// Returns `true` when `err` represents `SQLITE_FULL` (disk full or `max_page_count`).
    pub const fn is_disk_full_sqlite(err: &rusqlite::Error) -> bool {
        matches!(
            err,
            rusqlite::Error::SqliteFailure(ffi, _)
                if matches!(ffi.code, ErrorCode::DiskFull)
        )
    }

    /// Returns `true` when `err` represents `SQLITE_CORRUPT` or `SQLITE_NOTADB`.
    pub const fn is_corrupt_sqlite(err: &rusqlite::Error) -> bool {
        matches!(
            err,
            rusqlite::Error::SqliteFailure(ffi, _)
                if matches!(ffi.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
    }

    /// Returns `true` when `err` represents a permission/read-only SQLite failure.
    pub const fn is_permission_sqlite(err: &rusqlite::Error) -> bool {
        matches!(
            err,
            rusqlite::Error::SqliteFailure(ffi, _)
                if matches!(
                    ffi.code,
                    ErrorCode::PermissionDenied | ErrorCode::ReadOnly
                )
        )
    }

    /// Maps a `rusqlite::Error` into structured store variants when recognizable.
    pub fn from_sqlite(err: rusqlite::Error) -> Self {
        if Self::is_busy_sqlite(&err) {
            Self::BusyTimeout
        } else if Self::is_disk_full_sqlite(&err) {
            Self::DiskFull
        } else if Self::is_corrupt_sqlite(&err) {
            Self::CorruptDatabase {
                path: "<sqlite>".to_owned(),
                reason: err.to_string(),
            }
        } else if Self::is_permission_sqlite(&err) {
            Self::PermissionDenied {
                path: "<sqlite>".to_owned(),
                reason: err.to_string(),
            }
        } else {
            Self::Sqlite(err)
        }
    }

    /// Maps a `rusqlite::Error` with explicit database path context.
    pub fn from_sqlite_for_path(path: &Path, err: rusqlite::Error) -> Self {
        let display = path.display().to_string();
        if Self::is_busy_sqlite(&err) {
            Self::BusyTimeout
        } else if Self::is_disk_full_sqlite(&err) {
            Self::DiskFull
        } else if Self::is_corrupt_sqlite(&err) {
            Self::CorruptDatabase {
                path: display,
                reason: err.to_string(),
            }
        } else if Self::is_permission_sqlite(&err) {
            Self::PermissionDenied {
                path: display,
                reason: err.to_string(),
            }
        } else {
            Self::Sqlite(err)
        }
    }

    /// Maps an `io::Error` with path context, preserving permission denial cleanly.
    pub fn from_io_for_path(path: &Path, err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::PermissionDenied {
            Self::PermissionDenied {
                path: path.display().to_string(),
                reason: err.to_string(),
            }
        } else {
            Self::Io(err)
        }
    }
}
