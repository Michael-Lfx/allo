//! Compile-time write capability tokens, action reversibility, and immutable host config.

use std::path::{Component, Path, PathBuf, Prefix};

use flowy_core::persistence::ensure_no_symlink_components;
use serde::{Deserialize, Serialize};

use crate::ids::{
    MAX_WAL_ENTRIES_PER_TASK, MAX_WORK_SLOTS, SessionId, TaskId, TaskScopeId,
};
use crate::store_error::{StoreError, StoreResult};

/// Default bounded pending work queue capacity.
pub const DEFAULT_MAX_QUEUED_WORK: usize = 16;

/// Default reserved rollback CAS storage headroom (128 MiB).
pub const DEFAULT_ROLLBACK_RESERVE_BYTES: u64 = 128 * 1024 * 1024;

/// Default monotonic TTL for user approval tickets (5 minutes).
pub const DEFAULT_APPROVAL_TTL_SECS: u64 = 300;

/// Compile-time write token scoped strictly to Flowy's managed plan/whiteboard root.
///
/// This token intentionally has private fields and **no** `From`/`Into` conversion
/// into [`ScopedBusinessWrite`], guaranteeing at compile time that a Router holding
/// only managed plan write capability cannot call business-directory write APIs.
///
/// ```compile_fail,E0277
/// use std::path::PathBuf;
/// use flowy_agent_store::{ManagedPlanWrite, ScopedBusinessWrite, SessionId};
///
/// fn write_business(_cap: ScopedBusinessWrite) {}
///
/// let session = SessionId::new("sess-router").expect("valid session id");
/// let managed = ManagedPlanWrite::issue_for_managed_root(
///     session,
///     PathBuf::from("/tmp/flowy-managed"),
/// )
/// .expect("absolute managed root");
/// write_business(managed.into());
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct ManagedPlanWrite {
    _sealed: (),
    session_id: SessionId,
    managed_root: PathBuf,
}

impl ManagedPlanWrite {
    /// Issues a managed plan write capability for an absolute managed directory.
    pub fn issue_for_managed_root(
        session_id: SessionId,
        managed_root: PathBuf,
    ) -> StoreResult<Self> {
        validate_absolute_root(&managed_root)?;
        Ok(Self {
            _sealed: (),
            session_id,
            managed_root,
        })
    }

    /// Returns the owning session identifier.
    pub const fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// Returns the managed plan/whiteboard root directory.
    pub fn managed_root(&self) -> &Path {
        &self.managed_root
    }
}

/// Compile-time write token scoped strictly to one task's bound business workspace.
///
/// This token intentionally has private fields and **no** `From`/`Into` conversion
/// into [`ManagedPlanWrite`].
///
/// ```compile_fail,E0277
/// use std::path::PathBuf;
/// use flowy_agent_store::{ManagedPlanWrite, ScopedBusinessWrite, TaskId, TaskScopeId};
///
/// fn write_plan(_cap: ManagedPlanWrite) {}
///
/// let task = TaskId::new("task-1").expect("valid task id");
/// let scope = TaskScopeId::new("scope-1").expect("valid scope id");
/// let business = ScopedBusinessWrite::issue_for_task_scope(
///     task,
///     scope,
///     PathBuf::from("/tmp/user-workspace"),
/// )
/// .expect("absolute workspace root");
/// write_plan(business.into());
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct ScopedBusinessWrite {
    _sealed: (),
    task_id: TaskId,
    scope_id: TaskScopeId,
    workspace_root: PathBuf,
}

impl ScopedBusinessWrite {
    /// Issues a scoped business write capability bound to a single task and scope.
    pub fn issue_for_task_scope(
        task_id: TaskId,
        scope_id: TaskScopeId,
        workspace_root: PathBuf,
    ) -> StoreResult<Self> {
        validate_absolute_root(&workspace_root)?;
        Ok(Self {
            _sealed: (),
            task_id,
            scope_id,
            workspace_root,
        })
    }

    /// Returns the bound task identifier.
    pub const fn task_id(&self) -> &TaskId {
        &self.task_id
    }

    /// Returns the bound task scope identifier.
    pub const fn scope_id(&self) -> &TaskScopeId {
        &self.scope_id
    }

    /// Returns the bound business workspace root directory.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }
}

fn validate_absolute_root(path: &Path) -> StoreResult<()> {
    let raw_bytes = path.as_os_str().as_encoded_bytes();
    if raw_bytes.is_empty() || raw_bytes.contains(&0) {
        return Err(StoreError::InvalidCapabilityPath {
            reason: "capability root must be non-empty without NUL bytes"
                .to_owned(),
        });
    }
    let forbidden_prefix = raw_bytes.starts_with(br"\??\")
        || raw_bytes.starts_with(b"/??/")
        || raw_bytes.strip_prefix(br"\\?\").map_or_else(
            || raw_bytes.starts_with(br"\\") || raw_bytes.starts_with(b"//"),
            |rest| {
                !matches!(
                    rest,
                    [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()
                )
            },
        );
    if forbidden_prefix {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "capability root forbids UNC or device-namespace prefix: '{}'",
                path.display()
            ),
        });
    }
    if !path.is_absolute() {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "capability root must be absolute, got '{}'",
                path.display()
            ),
        });
    }
    if raw_bytes
        .split(|&byte| byte == b'/' || byte == b'\\')
        .any(|segment| segment == b"." || segment == b"..")
    {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "capability root must be canonical without '.' or '..': '{}'",
                path.display()
            ),
        });
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "capability root must be canonical without '.' or '..': '{}'",
                        path.display()
                    ),
                });
            }
            Component::Prefix(prefix) => {
                if !matches!(
                    prefix.kind(),
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_)
                ) {
                    return Err(StoreError::InvalidCapabilityPath {
                        reason: format!(
                            "capability root forbids non-local prefix: '{}'",
                            path.display()
                        ),
                    });
                }
            }
            Component::RootDir | Component::Normal(_) => {}
        }
    }
    ensure_no_symlink_components(path).map_err(|err| {
        StoreError::InvalidCapabilityPath {
            reason: err.to_string(),
        }
    })?;
    Ok(())
}

/// Five-tier action reversibility classification governing WAL snapshots and approval gates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionReversibility {
    /// Pure read/inspection with zero persistent side effects.
    ReadOnly,
    /// Write inside Flowy's managed plan/whiteboard/log directory.
    ManagedWrite,
    /// Local workspace mutation backed by CAS/WAL snapshot rollback.
    ReversibleLocalWrite,
    /// Local destructive or unrecoverable operation requiring explicit approval.
    IrreversibleLocal,
    /// External network, account, or third-party side effect requiring approval + idempotency.
    ExternalSideEffect,
}

impl ActionReversibility {
    /// Returns `true` when host policy requires an explicit single-use user approval ticket.
    pub const fn requires_user_approval(self) -> bool {
        matches!(self, Self::IrreversibleLocal | Self::ExternalSideEffect)
    }

    /// Returns `true` when the host must capture a CAS/WAL before-snapshot prior to mutation.
    pub const fn requires_wal_snapshot(self) -> bool {
        matches!(self, Self::ReversibleLocalWrite)
    }

    pub(crate) const fn as_db_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ManagedWrite => "managed_write",
            Self::ReversibleLocalWrite => "reversible_local_write",
            Self::IrreversibleLocal => "irreversible_local",
            Self::ExternalSideEffect => "external_side_effect",
        }
    }

    pub(crate) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "read_only" => Ok(Self::ReadOnly),
            "managed_write" => Ok(Self::ManagedWrite),
            "reversible_local_write" => Ok(Self::ReversibleLocalWrite),
            "irreversible_local" => Ok(Self::IrreversibleLocal),
            "external_side_effect" => Ok(Self::ExternalSideEffect),
            other => Err(StoreError::InvalidIdentifier {
                kind: "ActionReversibility",
                reason: format!("unknown reversibility '{other}'"),
            }),
        }
    }
}

/// Host-immutable security limits that model or tool outputs can never relax.
///
/// Intentionally omits `Deserialize` so untrusted payloads cannot forge unsafe limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SecurityPolicyTable {
    max_work_slots: u8,
    max_queued_work: usize,
    max_wal_entries_per_task: u64,
    rollback_reserve_bytes: u64,
    approval_ttl_secs: u64,
}

impl SecurityPolicyTable {
    /// Returns the maximum concurrent work slots.
    pub const fn max_work_slots(self) -> u8 {
        self.max_work_slots
    }

    /// Returns the bounded work queue capacity.
    pub const fn max_queued_work(self) -> usize {
        self.max_queued_work
    }

    /// Returns the per-task mutation WAL ceiling.
    pub const fn max_wal_entries_per_task(self) -> u64 {
        self.max_wal_entries_per_task
    }

    /// Returns the permanently isolated CAS rollback reserve in bytes.
    pub const fn rollback_reserve_bytes(self) -> u64 {
        self.rollback_reserve_bytes
    }

    /// Returns the monotonic approval ticket TTL in seconds.
    pub const fn approval_ttl_secs(self) -> u64 {
        self.approval_ttl_secs
    }
}

impl Default for SecurityPolicyTable {
    fn default() -> Self {
        Self {
            max_work_slots: MAX_WORK_SLOTS,
            max_queued_work: DEFAULT_MAX_QUEUED_WORK,
            max_wal_entries_per_task: MAX_WAL_ENTRIES_PER_TASK,
            rollback_reserve_bytes: DEFAULT_ROLLBACK_RESERVE_BYTES,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
        }
    }
}

/// Host-immutable execution and context budget limits.
///
/// Intentionally omits `Deserialize` so untrusted payloads cannot relax budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct BudgetPolicyTable {
    max_read_file_lines: usize,
    context_window_hard_cap_tokens: usize,
    compaction_token_threshold: usize,
    max_tool_steps_per_turn: u32,
    max_verify_repair_rounds: u8,
}

impl BudgetPolicyTable {
    /// Returns the maximum line count returned by a single `read_file` call.
    pub const fn max_read_file_lines(self) -> usize {
        self.max_read_file_lines
    }

    /// Returns the decimal hard context-window ceiling (`300_000` tokens) for
    /// Main and standard Work turns.
    pub const fn context_window_hard_cap_tokens(self) -> usize {
        self.context_window_hard_cap_tokens
    }

    /// Returns the nominal soft-compaction trigger threshold (`238_000`, i.e.
    /// 85% of `B = 280_000` at the 300,000 hard cap with 16,000 output reserve
    /// and 4,000 safety margin). Runtime compaction computes 85%/55% dynamically
    /// from each route's available input budget `B`.
    pub const fn compaction_token_threshold(self) -> usize {
        self.compaction_token_threshold
    }

    /// Returns the maximum tool invocations permitted in a single turn.
    pub const fn max_tool_steps_per_turn(self) -> u32 {
        self.max_tool_steps_per_turn
    }

    /// Returns the maximum automatic repair rounds after a verification failure.
    pub const fn max_verify_repair_rounds(self) -> u8 {
        self.max_verify_repair_rounds
    }
}

impl Default for BudgetPolicyTable {
    fn default() -> Self {
        Self {
            max_read_file_lines: 2_000,
            context_window_hard_cap_tokens: 300_000,
            compaction_token_threshold: 238_000,
            max_tool_steps_per_turn: 32,
            max_verify_repair_rounds: 2,
        }
    }
}

/// Host-immutable deterministic verification invariants.
///
/// Intentionally omits `Deserialize` so untrusted payloads cannot enable self-reported passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct VerificationPolicyTable {
    allow_self_report_pass: bool,
    require_artifact_digest_binding: bool,
    invalidate_on_post_verify_write: bool,
}

impl VerificationPolicyTable {
    /// Whether an agent's self-reported text can satisfy verification (always `false`).
    pub const fn allow_self_report_pass(self) -> bool {
        self.allow_self_report_pass
    }

    /// Whether verification reports must bind to an exact `SHA-256` artifact digest.
    pub const fn require_artifact_digest_binding(self) -> bool {
        self.require_artifact_digest_binding
    }

    /// Whether any subsequent WAL write invalidates an earlier verification report.
    pub const fn invalidate_on_post_verify_write(self) -> bool {
        self.invalidate_on_post_verify_write
    }
}

impl Default for VerificationPolicyTable {
    fn default() -> Self {
        Self {
            allow_self_report_pass: false,
            require_artifact_digest_binding: true,
            invalidate_on_post_verify_write: true,
        }
    }
}

/// Consolidated read-only host configuration across security, budget, and verification.
///
/// Intentionally omits `Deserialize`; constructed exclusively by the host process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HostImmutableConfig {
    security: SecurityPolicyTable,
    budget: BudgetPolicyTable,
    verification: VerificationPolicyTable,
}

impl HostImmutableConfig {
    /// Returns the immutable security policy table.
    pub const fn security(&self) -> &SecurityPolicyTable {
        &self.security
    }

    /// Returns the immutable execution budget policy table.
    pub const fn budget(&self) -> &BudgetPolicyTable {
        &self.budget
    }

    /// Returns the immutable verification policy table.
    pub const fn verification(&self) -> &VerificationPolicyTable {
        &self.verification
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        ActionReversibility, HostImmutableConfig, ManagedPlanWrite,
        ScopedBusinessWrite,
    };
    use crate::ids::{SessionId, TaskId, TaskScopeId};

    #[test]
    fn capability_tokens_require_absolute_paths() {
        let session = SessionId::new("sess-1").expect("valid");
        assert!(
            ManagedPlanWrite::issue_for_managed_root(
                session.clone(),
                PathBuf::from("relative")
            )
            .is_err()
        );

        let task = TaskId::new("task-1").expect("valid");
        let scope = TaskScopeId::new("scope-1").expect("valid");
        assert!(
            ScopedBusinessWrite::issue_for_task_scope(
                task.clone(),
                scope.clone(),
                PathBuf::from("relative/dir"),
            )
            .is_err()
        );

        let abs = std::env::temp_dir();
        let managed = ManagedPlanWrite::issue_for_managed_root(
            session.clone(),
            abs.clone(),
        )
        .expect("absolute");
        let business = ScopedBusinessWrite::issue_for_task_scope(
            task.clone(),
            scope.clone(),
            abs.clone(),
        )
        .expect("absolute");
        assert_eq!(managed.managed_root(), abs.as_path());
        assert_eq!(business.workspace_root(), abs.as_path());

        // Reject traversal, current-dir, NUL, UNC, and device-namespace paths.
        for hostile in [
            abs.join("..").join("escape"),
            abs.join(".").join("sub"),
            PathBuf::from(r"\\attacker\share\dir"),
            PathBuf::from(r"\\.\PhysicalDrive0"),
            PathBuf::from(r"\\?\UNC\attacker\share"),
            PathBuf::from(r"\\?\GLOBALROOT\Device\HarddiskVolume1"),
            PathBuf::from(r"\??\C:\Windows"),
            PathBuf::from("//attacker/share"),
            PathBuf::from(format!("{}\0null", abs.display())),
        ] {
            assert!(
                ManagedPlanWrite::issue_for_managed_root(
                    session.clone(),
                    hostile.clone()
                )
                .is_err(),
                "hostile managed root '{}' must be rejected",
                hostile.display()
            );
            assert!(
                ScopedBusinessWrite::issue_for_task_scope(
                    task.clone(),
                    scope.clone(),
                    hostile.clone()
                )
                .is_err(),
                "hostile workspace root '{}' must be rejected",
                hostile.display()
            );
        }

        // Canonicalized local paths (including Windows `\\?\C:\...` VerbatimDisk) must succeed.
        let canonical =
            std::fs::canonicalize(&abs).expect("canonicalize temp dir");
        assert!(
            ManagedPlanWrite::issue_for_managed_root(
                session,
                canonical.clone()
            )
            .is_ok(),
            "canonicalized local root '{}' must be accepted",
            canonical.display()
        );
        assert!(
            ScopedBusinessWrite::issue_for_task_scope(task, scope, canonical)
                .is_ok()
        );
    }

    #[test]
    fn reversibility_and_immutable_defaults_are_fail_closed() {
        assert!(!ActionReversibility::ReadOnly.requires_user_approval());
        assert!(!ActionReversibility::ManagedWrite.requires_user_approval());
        assert!(
            ActionReversibility::ReversibleLocalWrite.requires_wal_snapshot()
        );
        assert!(
            ActionReversibility::IrreversibleLocal.requires_user_approval()
        );
        assert!(
            ActionReversibility::ExternalSideEffect.requires_user_approval()
        );

        let cfg = HostImmutableConfig::default();
        assert_eq!(cfg.security().max_work_slots(), 4);
        assert_eq!(cfg.security().max_queued_work(), 16);
        assert_eq!(cfg.security().max_wal_entries_per_task(), 256);
        assert_eq!(cfg.budget().max_read_file_lines(), 2_000);
        assert_eq!(cfg.budget().context_window_hard_cap_tokens(), 300_000);
        assert_eq!(cfg.budget().compaction_token_threshold(), 238_000);
        assert_eq!(cfg.budget().max_verify_repair_rounds(), 2);
        assert!(!cfg.verification().allow_self_report_pass());
        assert!(cfg.verification().require_artifact_digest_binding());
        assert!(cfg.verification().invalidate_on_post_verify_write());
    }
}
