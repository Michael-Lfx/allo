//! Capability-oriented workspace scope shell for Flowy 1.8.
//!
//! Replaces raw path-string authorization with four layered mechanisms:
//! - [`volume_probe`]: fail-closed filesystem detection (blocks exFAT/FAT32/SMB/UNC)
//! - [`handle_guard`]: non-following directory/member pinning + `.flowy/reports/` slot
//! - [`ticket_gate`]: zero-lock approval wait + ordered locking + lock-held `prepare()`
//! - [`action_policy`]: 5-tier reversibility auto-policy (no YOLO), Windows Phase-1 shell block

pub mod action_policy;
pub mod handle_guard;
mod member_probe;
pub mod ticket_gate;
pub mod volume_probe;

#[cfg(test)]
mod scope_tests;

use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_core::tools::has_reserved_device_component;
use flowy_agent_store::StoreError;
use thiserror::Error;

use crate::local_path::{
    has_unc_or_device_prefix, resolve_safe_local_dir, resolve_safe_local_file,
};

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

/// Verified member snapshot plus modification timestamp for workspace target locking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfinedMemberSnapshot {
    pub(crate) info: PinnedMemberInfo,
    pub(crate) modified_ms: u64,
}

/// Verifies that `raw` resolves inside `workspace_root` to a non-symlink regular
/// file (accepting relative or confined absolute paths), enforcing top-down
/// reparse checks, non-following pinned file open, and bounded streaming SHA-256.
pub(crate) fn inspect_confined_workspace_file(
    workspace_root: &Path,
    raw: &str,
    max_bytes: u64,
) -> Result<ConfinedMemberSnapshot, ScopeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || has_unc_or_device_prefix(trimmed)
        || has_reserved_device_component(Path::new(trimmed))
    {
        return Err(ScopeError::UnsafePath {
            path: PathBuf::from(trimmed),
            reason: "empty, UNC/device, or reserved workspace path".to_owned(),
        });
    }
    let abs_root = if workspace_root.is_absolute() {
        workspace_root.to_path_buf()
    } else {
        std::path::absolute(workspace_root)?
    };
    let canon_root = resolve_safe_local_dir(&abs_root).ok_or_else(|| {
        ScopeError::SymlinkOrReparseRejected {
            path: workspace_root.to_path_buf(),
        }
    })?;

    let raw_path = Path::new(trimmed);
    let norm_rel = if raw_path.is_absolute() {
        if let Ok(raw_tail) = raw_path
            .strip_prefix(workspace_root)
            .or_else(|_| raw_path.strip_prefix(&canon_root))
        {
            let raw_norm = member_probe::normalize_strict_rel_path(raw_tail)?;
            member_probe::verify_no_reparse_chain_at(
                &canon_root,
                None,
                &raw_norm,
                true,
            )?;
        }
        let canon_file = resolve_safe_local_file(trimmed).ok_or_else(|| {
            ScopeError::UnsafePath {
                path: PathBuf::from(trimmed),
                reason: "target is not a safe regular local file".to_owned(),
            }
        })?;
        let rel = canon_file.strip_prefix(&canon_root).map_err(|_| {
            ScopeError::OutOfScope {
                path: PathBuf::from(trimmed),
            }
        })?;
        member_probe::normalize_strict_rel_path(rel)?
    } else {
        member_probe::normalize_strict_rel_path(raw_path)?
    };

    let (info, modified_ms) = member_probe::inspect_member_at_root(
        &canon_root,
        &norm_rel,
        max_bytes,
        None,
    )?;
    Ok(ConfinedMemberSnapshot { info, modified_ms })
}
