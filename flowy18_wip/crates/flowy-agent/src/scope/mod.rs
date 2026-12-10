//! Capability-oriented workspace scope shell for Flowy 1.8.
//!
//! Replaces raw path-string authorization with four layered mechanisms:
//! - [`volume_probe`]: fail-closed filesystem detection (blocks exFAT/FAT32/SMB/UNC)
//! - [`handle_guard`]: non-following directory/member pinning + `.flowy/reports/` slot
//! - [`ticket_gate`]: zero-lock approval wait + ordered locking + lock-held `prepare()`
//! - [`action_policy`]: 5-tier reversibility auto-policy (no YOLO), Windows Phase-1 shell block

pub mod action_policy;
pub mod handle_guard;
pub mod ticket_gate;
pub mod volume_probe;

#[cfg(test)]
mod scope_tests;

use std::io;
use std::path::PathBuf;

use flowy_agent_store::StoreError;
use thiserror::Error;

pub use action_policy::{
    ActionDecision, ActionRequest, HostConfigGuard, HostImmutableField,
    TargetPlatform, evaluate_action_policy,
};
pub use handle_guard::{PinMode, PinnedMemberInfo, TaskScopeGuard, WriteActor};
pub use ticket_gate::{
    ApprovalTicketSpec, MemberFingerprint, MemberLockTable, OrderedMemberLocks,
    PendingApprovalBundle, PreparedExecutionLease, confirm_and_prepare,
    issue_approval_wait_ticket,
};
pub use volume_probe::{
    COPY_TO_LOCAL_DISK_HINT, OsVolumeInspector, VolumeFilesystemInspector,
    VolumeKind, VolumeProbeReport, probe_volume, probe_volume_with,
};

/// Unified fail-closed error surface across volume probing, scope pinning,
/// ticket verification, and host policy enforcement.
#[derive(Debug, Error)]
pub enum ScopeError {
    #[error(
        "unsupported volume for '{path}' ({kind:?}, fs='{fs_name}'): {remediation}"
    )]
    UnsupportedVolume {
        path: PathBuf,
        kind: VolumeKind,
        fs_name: String,
        remediation: &'static str,
    },

    #[error("unsafe workspace path '{path}': {reason}")]
    UnsafePath { path: PathBuf, reason: String },

    #[error("symlink or unsafe reparse point rejected: '{path}'")]
    SymlinkOrReparseRejected { path: PathBuf },

    #[error("path escapes bound task scope: '{path}'")]
    OutOfScope { path: PathBuf },

    #[error(
        "creating new subdirectories is forbidden in frozen inventory mode: '{path}'"
    )]
    SubdirCreationForbidden { path: PathBuf },

    #[error(
        "writes to reserved report slot '.flowy/reports/' are forbidden for model tools: '{path}'"
    )]
    ReservedReportSlotDenied { path: PathBuf },

    #[error("scope member '{path}' changed before execution: {reason}")]
    MemberChanged { path: PathBuf, reason: String },

    #[error(
        "scope member '{path}' exceeded size ceiling ({observed_bytes} > {ceiling_bytes} bytes)"
    )]
    SizeCeilingExceeded {
        path: PathBuf,
        observed_bytes: u64,
        ceiling_bytes: u64,
    },

    #[error("approval ticket '{ticket_id}' invalidated: {reason}")]
    TicketInvalidated { ticket_id: String, reason: String },

    #[error("action denied by policy ({code}): {reason}")]
    PolicyDenied { code: &'static str, reason: String },

    #[error("model cannot mutate host-immutable config field {field:?}")]
    ImmutableConfigViolation { field: HostImmutableField },

    #[error(transparent)]
    Store(#[from] StoreError),

    #[error("scope I/O error: {0}")]
    Io(#[from] io::Error),
}
