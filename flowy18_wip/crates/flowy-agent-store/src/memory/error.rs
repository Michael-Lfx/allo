//! Structured error types for `flowy-agent-store::memory`.

use std::io;

use rusqlite::ErrorCode;
use thiserror::Error;

/// Unified result alias for local memory store operations.
pub type MemoryResult<T> = Result<T, MemoryError>;

/// Structured failures returned by [`super::MemoryStore`] and its scoped service facade.
#[derive(Debug, Error)]
pub enum MemoryError {
    /// `SQLite` remained busy beyond `busy_timeout`.
    #[error("memory database busy timeout exceeded")]
    BusyTimeout,

    /// Input failed domain validation (blank, NUL byte, over-length, unknown enum, immutable target).
    #[error("invalid memory input: {reason}")]
    Validation { reason: String },

    /// Requested scope or `(subject_id, matter_id)` binding violates isolation rules.
    #[error("invalid memory scope: {reason}")]
    InvalidScope { reason: String },

    /// Subject or item does not exist within the requested scope.
    #[error("memory record not found in scope")]
    NotFound,

    /// Optimistic concurrency check failed (`expected_rev` did not match current `row_rev`).
    #[error(
        "memory version conflict (expected rev {expected_rev}, current rev {current_rev})"
    )]
    Conflict { expected_rev: i64, current_rev: i64 },

    /// Existing database file is not a valid `SQLite` database or failed path safety checks.
    #[error("invalid memory database file: {reason}")]
    InvalidDatabaseFile { reason: String },

    /// Existing database has an unsupported `PRAGMA user_version`.
    #[error("unsupported memory schema version {found} (expected {expected})")]
    UnsupportedSchemaVersion { found: u32, expected: u32 },

    /// Existing database failed strict v1 schema, constraint, index, or seed verification.
    #[error("incompatible memory schema: {reason}")]
    InvalidSchema { reason: String },

    /// Background memory worker is no longer running.
    #[error("memory service worker is unavailable")]
    ServiceClosed,

    /// Underlying filesystem I/O error.
    #[error("memory filesystem I/O error: {0}")]
    Io(#[from] io::Error),

    /// Underlying `SQLite` error.
    #[error("memory sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl MemoryError {
    /// Returns `true` when `err` represents `SQLITE_BUSY` or `SQLITE_LOCKED`.
    pub const fn is_busy_sqlite(err: &rusqlite::Error) -> bool {
        matches!(
            err,
            rusqlite::Error::SqliteFailure(ffi, _)
                if matches!(ffi.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        )
    }

    /// Maps `rusqlite::Error` into [`Self::BusyTimeout`] when busy/locked, or [`Self::Sqlite`].
    pub fn from_sqlite(err: rusqlite::Error) -> Self {
        if Self::is_busy_sqlite(&err) {
            Self::BusyTimeout
        } else {
            Self::Sqlite(err)
        }
    }
}
