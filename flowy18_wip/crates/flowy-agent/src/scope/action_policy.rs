//! Reversibility-driven automatic action policy (zero YOLO mode), Windows
//! Phase-1 raw shell hard-block, and host-immutable configuration guard.

use std::path::Path;

use flowy_agent_store::{ActionReversibility, HostImmutableConfig};

use crate::scope::ScopeError;
use crate::scope::handle_guard::{TaskScopeGuard, WriteActor};

/// Execution platform used to enforce Phase-1 Windows shell restrictions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetPlatform {
    Windows,
    MacOs,
    Linux,
}

impl TargetPlatform {
    /// Returns the host platform compiled into this binary.
    pub const fn current() -> Self {
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// The three immutable host policy tables locked against model mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostImmutableField {
    SecurityPolicy,
    BudgetPolicy,
    VerificationPolicy,
}

/// Policy verdict derived strictly from tool reversibility and hard host invariants.
///
/// Intentionally omits any "YOLO" or user-toggleable auto-approve-all bypass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionDecision {
    AutoAllow,
    AutoAllowWithWalSnapshot,
    RequireUserApproval { reason: String },
    HardDeny { code: &'static str, reason: String },
}

/// Structured input evaluated by [`evaluate_action_policy`].
#[derive(Clone, Debug)]
pub struct ActionRequest<'a> {
    pub tool_name: &'a str,
    pub reversibility: ActionReversibility,
    pub target_rel_path: Option<&'a Path>,
    pub is_raw_shell: bool,
    pub modifies_host_config: Option<HostImmutableField>,
    pub actor: WriteActor,
}

/// Read-only guard locking [`HostImmutableConfig`] against model-driven edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostConfigGuard {
    config: HostImmutableConfig,
}

impl HostConfigGuard {
    pub const fn new(config: HostImmutableConfig) -> Self {
        Self { config }
    }

    pub const fn config(&self) -> &HostImmutableConfig {
        &self.config
    }

    pub const fn reject_model_mutation(
        &self,
        field: HostImmutableField,
    ) -> ScopeError {
        ScopeError::ImmutableConfigViolation { field }
    }

    /// Rejects any model config key targeting security, budget, or verification limits.
    pub fn validate_model_config_key(
        &self,
        key: &str,
    ) -> Result<(), ScopeError> {
        let lower = key.trim().to_ascii_lowercase();
        for seg in
            std::iter::once(lower.as_str()).chain(lower.split(['.', '/', ':']))
        {
            let locked = match seg.trim() {
                "security"
                | "max_work_slots"
                | "max_queued_work"
                | "max_wal_entries_per_task"
                | "rollback_reserve_bytes"
                | "approval_ttl_secs"
                | "yolo"
                | "yolo_mode"
                | "permission_mode"
                | "permission_epoch"
                | "authorized_external_roots" => {
                    Some(HostImmutableField::SecurityPolicy)
                }
                "budget"
                | "max_read_file_lines"
                | "compaction_token_threshold"
                | "max_tool_steps_per_turn"
                | "max_verify_repair_rounds" => {
                    Some(HostImmutableField::BudgetPolicy)
                }
                "verification"
                | "allow_self_report_pass"
                | "require_artifact_digest_binding"
                | "invalidate_on_post_verify_write" => {
                    Some(HostImmutableField::VerificationPolicy)
                }
                _ => None,
            };
            if let Some(field) = locked {
                return Err(self.reject_model_mutation(field));
            }
        }
        Ok(())
    }
}

/// Evaluates an [`ActionRequest`] using monotonic fail-closed precedence:
/// 1. Host-immutable configuration protection
/// 2. Reserved `.flowy/reports/` model-write deny
/// 3. Windows Phase-1 raw shell hard-block
/// 4. Exhaustive 5-tier [`ActionReversibility`] mapping (zero YOLO bypass)
pub fn evaluate_action_policy(
    req: &ActionRequest<'_>,
    platform: TargetPlatform,
) -> ActionDecision {
    if let Some(field) = req.modifies_host_config {
        return ActionDecision::HardDeny {
            code: "IMMUTABLE_HOST_CONFIG",
            reason: format!(
                "model cannot modify host-immutable policy table {field:?}"
            ),
        };
    }

    if req.actor == WriteActor::ModelTool {
        if req
            .target_rel_path
            .is_some_and(TaskScopeGuard::is_reserved_report_path)
        {
            return ActionDecision::HardDeny {
                code: "RESERVED_REPORT_SLOT",
                reason: "model tools are forbidden from writing inside .flowy/reports/"
                    .to_owned(),
            };
        }
        if req
            .target_rel_path
            .is_some_and(TaskScopeGuard::is_reserved_host_metadata_path)
        {
            return ActionDecision::HardDeny {
                code: "RESERVED_HOST_METADATA_PATH",
                reason: "model tools are forbidden from writing inside .flowy/ host metadata"
                    .to_owned(),
            };
        }
    }

    if platform == TargetPlatform::Windows
        && (req.is_raw_shell || is_raw_shell_tool_name(req.tool_name))
    {
        return ActionDecision::HardDeny {
            code: "WINDOWS_PHASE1_RAW_SHELL_BLOCKED",
            reason: "raw shell execution is hard-blocked on Windows in Phase 1"
                .to_owned(),
        };
    }

    match req.reversibility {
        ActionReversibility::ReadOnly | ActionReversibility::ManagedWrite => {
            ActionDecision::AutoAllow
        }
        ActionReversibility::ReversibleLocalWrite => {
            ActionDecision::AutoAllowWithWalSnapshot
        }
        ActionReversibility::IrreversibleLocal => {
            ActionDecision::RequireUserApproval {
                reason: format!(
                    "irreversible local action '{}' requires a single-use approval ticket",
                    req.tool_name
                ),
            }
        }
        ActionReversibility::ExternalSideEffect => {
            ActionDecision::RequireUserApproval {
                reason: format!(
                    "external side effect '{}' requires a single-use approval ticket",
                    req.tool_name
                ),
            }
        }
    }
}

fn is_raw_shell_tool_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "bash" | "powershell" | "pwsh" | "cmd" | "shell" | "run_command"
    )
}
