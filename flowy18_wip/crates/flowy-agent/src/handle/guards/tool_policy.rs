//! Pure, lock-free, I/O-free unified tool policy evaluation and multi-target
//! verdict aggregation for Flowy 1.8.
//!
//! Host callers collect verified runtime facts into [`PolicyRequest`], invoke
//! [`evaluate_tool_policy`], and route the resulting [`PolicyVerdict`] through
//! [`route_verdict`] at one single consumption boundary.

use std::path::PathBuf;

use flowy_agent_core::PermissionMode;
use flowy_agent_store::ActionReversibility;

use crate::scope::action_policy::{
    ActionDecision, ActionRequest, HostImmutableField, TargetPlatform,
    evaluate_action_policy,
};
use crate::scope::handle_guard::WriteActor;

/// Stable hard-deny and approval reason codes split by root cause.
pub(super) const CODE_IMMUTABLE_HOST_CONFIG: &str = "IMMUTABLE_HOST_CONFIG";
pub(super) const CODE_RESERVED_REPORT_SLOT: &str = "RESERVED_REPORT_SLOT";
pub(super) const CODE_RESERVED_HOST_METADATA_PATH: &str =
    "RESERVED_HOST_METADATA_PATH";
pub(super) const CODE_SYMLINK_OR_UNSAFE_REPARSE: &str =
    "SYMLINK_OR_UNSAFE_REPARSE_DENIED";
pub(super) const CODE_USER_DENIED: &str = "USER_DENIED";
pub(super) const CODE_EXTERNAL_DIR_CONFIRM: &str =
    "EXTERNAL_DIRECTORY_CONFIRM_REQUIRED";
pub(super) const CODE_EXCEEDS_ROLLBACK_RESERVE: &str =
    "EXCEEDS_ROLLBACK_RESERVE_CONFIRM_REQUIRED";
pub(super) const CODE_PERMANENT_DELETE_CONFIRM: &str =
    "PERMANENT_DELETE_CONFIRM_REQUIRED";
pub(super) const CODE_WORKSPACE_SCOPE_EXPAND: &str =
    "WORKSPACE_SCOPE_EXPAND_REQUIRED";
pub(super) const CODE_RECOVERABLE_TRASH_DELETE: &str =
    "RECOVERABLE_TRASH_DELETE_REVIEW";
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
pub(super) const CODE_MANAGED_DEPENDENCY_INSTALL: &str =
    "MANAGED_DEPENDENCY_INSTALL_REVIEW";
pub(super) const CODE_DECLARED_EXTERNAL_SEND: &str =
    "DECLARED_EXTERNAL_SEND_REVIEW";
pub(super) const CODE_THIRD_PARTY_SCRIPT: &str =
    "THIRD_PARTY_SCRIPT_CONFIRM_REQUIRED";
pub(super) const CODE_UNVERIFIED_COMMAND_SIDE_EFFECTS: &str =
    "UNVERIFIED_COMMAND_CONFIRM_REQUIRED";
pub(super) const CODE_PROVIDER_CONFIRM: &str = "PROVIDER_CONFIRM_REQUIRED";

/// Determines whether a pending approval risk may be relaxed by session
/// `FullAccess` or must remain an explicit user confirmation floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ApprovalFloor {
    /// Routine controlled risks inside the workspace or authorized external
    /// folders: bypassed with zero prompts and zero Guardian calls under
    /// [`PermissionMode::FullAccess`].
    SessionMode,
    /// Desktop safety floors (first write to an unauthorized external folder,
    /// physical permanent deletion of existing user files, or in-place
    /// overwrite exceeding CAS rollback reserve): require explicit user
    /// confirmation even under `FullAccess` and are never delegated to
    /// Guardian.
    ExplicitUser,
}

/// Canonical target zone classified by the host before policy evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum TargetZone {
    Workspace,
    ManagedScratch,
    AuthorizedExternal,
    UnauthorizedExternal,
    ReservedHostMetadata,
    ReservedReportSlot,
}

/// Structured target reference collected by the host from verified tool args.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TargetRef {
    Path {
        normalized: PathBuf,
        zone: TargetZone,
        exists: bool,
        byte_size: Option<u64>,
        symlink_or_unsafe_reparse: bool,
        in_declared_write_targets: bool,
    },
    Network {
        destination: String,
        user_specified: bool,
    },
    Subcommand {
        summary: String,
    },
}

/// Named risk classification produced by [`evaluate_tool_policy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum RiskKind {
    WorkspaceScopeExpand,
    #[cfg(any(test, all(windows, target_arch = "x86_64")))]
    ManagedDependencyInstall,
    RecoverableTrashDelete,
    DeclaredExternalSend,
    ThirdPartyScript,
    UnverifiedCommandSideEffects,
    ProviderApproval,
    UnauthorizedExternalDirectory,
    PermanentUserFileDelete,
    InPlaceOverwriteExceedsReserve,
}

/// One structured risk finding attached to [`PolicyVerdict::RequireApproval`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RiskFinding {
    pub(super) code: &'static str,
    pub(super) kind: RiskKind,
    pub(super) floor: ApprovalFloor,
    pub(super) reviewable: bool,
    pub(super) target_index: Option<usize>,
    pub(super) reason: String,
}

/// Execution obligations that MUST still be enforced even when a call is
/// allowed (including under `FullAccess`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ExecutionObligations {
    pub(super) require_wal_backup: bool,
    pub(super) require_workspace_lock_expand: bool,
    pub(super) require_irreversible_bypass_audit: bool,
    pub(super) require_provider_binding_check: bool,
    pub(super) record_audit_event: bool,
}

impl ExecutionObligations {
    const fn merge(self, other: Self) -> Self {
        Self {
            require_wal_backup: self.require_wal_backup
                || other.require_wal_backup,
            require_workspace_lock_expand: self.require_workspace_lock_expand
                || other.require_workspace_lock_expand,
            require_irreversible_bypass_audit: self
                .require_irreversible_bypass_audit
                || other.require_irreversible_bypass_audit,
            require_provider_binding_check: self.require_provider_binding_check
                || other.require_provider_binding_check,
            record_audit_event: self.record_audit_event
                || other.record_audit_event,
        }
    }
}

/// Outcome of the pure local policy evaluator before mode/Guardian routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PolicyVerdict {
    Allow {
        obligations: ExecutionObligations,
    },
    RequireApproval {
        risks: Vec<RiskFinding>,
        floor: ApprovalFloor,
        reviewable: bool,
        obligations: ExecutionObligations,
    },
    HardDeny {
        code: &'static str,
        reason: String,
    },
}

/// Final routed action produced by [`route_verdict`] after applying session
/// [`PermissionMode`] and Guardian availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoutedDecision {
    Allow,
    Review,
    Ask,
    Deny,
}

/// Host-collected facts evaluated by [`evaluate_tool_policy`].
#[derive(Clone, Debug)]
pub(super) struct PolicyRequest<'a> {
    pub(super) tool_name: &'a str,
    pub(super) platform: TargetPlatform,
    pub(super) is_read_only: bool,
    pub(super) is_host_orchestration: bool,
    pub(super) is_official_bundled_skill_script: bool,
    pub(super) is_raw_shell: bool,
    pub(super) modifies_host_config: Option<HostImmutableField>,
    pub(super) turn_denied_reason: Option<&'a str>,
    pub(super) shell_hard_deny: Option<(&'static str, String)>,
    pub(super) provider_hard_deny: Option<String>,
    pub(super) rollback_reserve_bytes: u64,
    pub(super) has_scoped_write_targets: bool,
    pub(super) targets: Vec<TargetRef>,
    pub(super) extra_risks: Vec<RiskFinding>,
    pub(super) obligations: ExecutionObligations,
}

impl<'a> PolicyRequest<'a> {
    #[must_use]
    pub(super) fn new(tool_name: &'a str, platform: TargetPlatform) -> Self {
        Self {
            tool_name,
            platform,
            is_read_only: false,
            is_host_orchestration: false,
            is_official_bundled_skill_script: false,
            is_raw_shell: false,
            modifies_host_config: None,
            turn_denied_reason: None,
            shell_hard_deny: None,
            provider_hard_deny: None,
            rollback_reserve_bytes: 0,
            has_scoped_write_targets: false,
            targets: Vec::new(),
            extra_risks: Vec::new(),
            obligations: ExecutionObligations::default(),
        }
    }
}

/// Pure local policy evaluator. Never performs I/O, never acquires locks, and
/// never mutates or consumes approval grants.
#[must_use]
pub(super) fn evaluate_tool_policy(req: &PolicyRequest<'_>) -> PolicyVerdict {
    if !req.is_read_only
        && let Some(reason) = req.turn_denied_reason
    {
        return PolicyVerdict::HardDeny {
            code: CODE_USER_DENIED,
            reason: format!(
                "{CODE_USER_DENIED}: user denied a risky action in this turn ({reason}); bypassing with {} is forbidden",
                req.tool_name
            ),
        };
    }

    if let Some((code, reason)) = &req.shell_hard_deny {
        return PolicyVerdict::HardDeny {
            code,
            reason: format!("{code}: {reason}"),
        };
    }

    if let Some(reason) = &req.provider_hard_deny {
        return PolicyVerdict::HardDeny {
            code: "PROVIDER_DENIED",
            reason: reason.clone(),
        };
    }

    // Check host-immutable config and Windows Phase-1 raw shell via the shared
    // `action_policy` invariants.
    let base_action = evaluate_action_policy(
        &ActionRequest {
            tool_name: req.tool_name,
            reversibility: if req.is_read_only {
                ActionReversibility::ReadOnly
            } else {
                ActionReversibility::ReversibleLocalWrite
            },
            target_rel_path: None,
            is_raw_shell: req.is_raw_shell,
            modifies_host_config: req.modifies_host_config,
            actor: WriteActor::ModelTool,
        },
        req.platform,
    );
    if let ActionDecision::HardDeny { code, reason } = base_action {
        return PolicyVerdict::HardDeny { code, reason };
    }

    if req.is_read_only || req.is_host_orchestration {
        return PolicyVerdict::Allow {
            obligations: req.obligations,
        };
    }

    // Evaluate every target independently, then aggregate worst-wins so target
    // ordering never alters the final verdict.
    let mut per_item: Vec<PolicyVerdict> = Vec::new();
    for (idx, target) in req.targets.iter().enumerate() {
        per_item.push(evaluate_target(req, idx, target));
    }

    if req.is_official_bundled_skill_script && req.extra_risks.is_empty() {
        let mut obligations = req.obligations;
        obligations.record_audit_event = true;
        per_item.push(PolicyVerdict::Allow { obligations });
    } else if !req.extra_risks.is_empty() {
        for risk in &req.extra_risks {
            let mut obligations = req.obligations;
            obligations.record_audit_event = true;
            if risk.kind == RiskKind::InPlaceOverwriteExceedsReserve {
                obligations.require_irreversible_bypass_audit = true;
            }
            if risk.kind == RiskKind::WorkspaceScopeExpand {
                obligations.require_workspace_lock_expand = true;
            }
            if risk.kind == RiskKind::ProviderApproval {
                obligations.require_provider_binding_check = true;
            }
            per_item.push(PolicyVerdict::RequireApproval {
                risks: vec![risk.clone()],
                floor: risk.floor,
                reviewable: risk.floor == ApprovalFloor::SessionMode
                    && risk.reviewable,
                obligations,
            });
        }
    }

    if per_item.is_empty() {
        return PolicyVerdict::Allow {
            obligations: req.obligations,
        };
    }

    aggregate_verdicts(&per_item)
}

fn evaluate_target(
    req: &PolicyRequest<'_>,
    idx: usize,
    target: &TargetRef,
) -> PolicyVerdict {
    match target {
        TargetRef::Path {
            normalized,
            zone,
            exists,
            byte_size,
            symlink_or_unsafe_reparse,
            in_declared_write_targets,
        } => {
            if *zone == TargetZone::ReservedReportSlot {
                return PolicyVerdict::HardDeny {
                    code: CODE_RESERVED_REPORT_SLOT,
                    reason: format!(
                        "{CODE_RESERVED_REPORT_SLOT}: model tool `{}` cannot write inside .flowy/reports/: {}",
                        req.tool_name,
                        normalized.display()
                    ),
                };
            }
            if *zone == TargetZone::ReservedHostMetadata {
                return PolicyVerdict::HardDeny {
                    code: CODE_RESERVED_HOST_METADATA_PATH,
                    reason: format!(
                        "{CODE_RESERVED_HOST_METADATA_PATH}: model tool `{}` cannot write inside .flowy/ host metadata: {}",
                        req.tool_name,
                        normalized.display()
                    ),
                };
            }
            if *symlink_or_unsafe_reparse {
                return PolicyVerdict::HardDeny {
                    code: CODE_SYMLINK_OR_UNSAFE_REPARSE,
                    reason: format!(
                        "{CODE_SYMLINK_OR_UNSAFE_REPARSE}: refusing symlink or unsafe reparse point `{}`",
                        normalized.display()
                    ),
                };
            }
            let mut risks = Vec::new();
            let mut obligations = req.obligations;
            if *zone == TargetZone::UnauthorizedExternal {
                risks.push(RiskFinding {
                    code: CODE_EXTERNAL_DIR_CONFIRM,
                    kind: RiskKind::UnauthorizedExternalDirectory,
                    floor: ApprovalFloor::ExplicitUser,
                    reviewable: false,
                    target_index: Some(idx),
                    reason: format!(
                        "modifying `{}` outside the workspace and authorized folders requires directory confirmation",
                        normalized.display()
                    ),
                });
            } else if *zone == TargetZone::Workspace
                && req.has_scoped_write_targets
                && !*in_declared_write_targets
            {
                obligations.require_workspace_lock_expand = true;
                risks.push(RiskFinding {
                    code: CODE_WORKSPACE_SCOPE_EXPAND,
                    kind: RiskKind::WorkspaceScopeExpand,
                    floor: ApprovalFloor::SessionMode,
                    reviewable: true,
                    target_index: Some(idx),
                    reason: format!(
                        "writing `{}` expands the current workspace write scope",
                        normalized.display()
                    ),
                });
            }

            if *exists
                && *zone != TargetZone::ManagedScratch
                && let Some(size) = *byte_size
                && size > req.rollback_reserve_bytes
            {
                obligations.require_irreversible_bypass_audit = true;
                risks.push(RiskFinding {
                    code: CODE_EXCEEDS_ROLLBACK_RESERVE,
                    kind: RiskKind::InPlaceOverwriteExceedsReserve,
                    floor: ApprovalFloor::ExplicitUser,
                    reviewable: false,
                    target_index: Some(idx),
                    reason: format!(
                        "overwriting `{}` ({size} bytes) exceeds CAS rollback reserve ({} bytes) and cannot be undone",
                        normalized.display(),
                        req.rollback_reserve_bytes
                    ),
                });
            } else if *zone != TargetZone::ManagedScratch {
                obligations.require_wal_backup = true;
            }

            if risks.is_empty() {
                PolicyVerdict::Allow { obligations }
            } else {
                let floor = if risks
                    .iter()
                    .any(|r| r.floor == ApprovalFloor::ExplicitUser)
                {
                    ApprovalFloor::ExplicitUser
                } else {
                    ApprovalFloor::SessionMode
                };
                let reviewable = floor == ApprovalFloor::SessionMode
                    && risks.iter().all(|r| r.reviewable);
                PolicyVerdict::RequireApproval {
                    risks,
                    floor,
                    reviewable,
                    obligations,
                }
            }
        }
        TargetRef::Network {
            destination,
            user_specified,
        } => {
            if *user_specified {
                PolicyVerdict::RequireApproval {
                    risks: vec![RiskFinding {
                        code: CODE_DECLARED_EXTERNAL_SEND,
                        kind: RiskKind::DeclaredExternalSend,
                        floor: ApprovalFloor::SessionMode,
                        reviewable: true,
                        target_index: Some(idx),
                        reason: format!(
                            "sending selected content to user-specified destination `{destination}`"
                        ),
                    }],
                    floor: ApprovalFloor::SessionMode,
                    reviewable: true,
                    obligations: ExecutionObligations {
                        record_audit_event: true,
                        ..req.obligations
                    },
                }
            } else {
                PolicyVerdict::RequireApproval {
                    risks: vec![RiskFinding {
                        code: CODE_UNVERIFIED_COMMAND_SIDE_EFFECTS,
                        kind: RiskKind::UnverifiedCommandSideEffects,
                        floor: ApprovalFloor::SessionMode,
                        reviewable: false,
                        target_index: Some(idx),
                        reason: format!(
                            "network destination `{destination}` was not explicitly specified by the user"
                        ),
                    }],
                    floor: ApprovalFloor::SessionMode,
                    reviewable: false,
                    obligations: ExecutionObligations {
                        record_audit_event: true,
                        ..req.obligations
                    },
                }
            }
        }
        TargetRef::Subcommand { .. } => PolicyVerdict::Allow {
            obligations: req.obligations,
        },
    }
}

/// Order-independent worst-wins aggregator:
/// `HardDeny > RequireApproval(ExplicitUser) > RequireApproval(SessionMode) > Allow`.
#[must_use]
pub(super) fn aggregate_verdicts(verdicts: &[PolicyVerdict]) -> PolicyVerdict {
    let mut combined_obligations = ExecutionObligations::default();
    let mut combined_risks: Vec<RiskFinding> = Vec::new();
    let mut worst_floor = ApprovalFloor::SessionMode;
    let mut all_reviewable = true;

    for verdict in verdicts {
        match verdict {
            PolicyVerdict::HardDeny { code, reason } => {
                return PolicyVerdict::HardDeny {
                    code,
                    reason: reason.clone(),
                };
            }
            PolicyVerdict::RequireApproval {
                risks,
                floor,
                reviewable,
                obligations,
            } => {
                combined_obligations = combined_obligations.merge(*obligations);
                combined_risks.extend(risks.iter().cloned());
                if *floor == ApprovalFloor::ExplicitUser {
                    worst_floor = ApprovalFloor::ExplicitUser;
                }
                if !*reviewable {
                    all_reviewable = false;
                }
            }
            PolicyVerdict::Allow { obligations } => {
                combined_obligations = combined_obligations.merge(*obligations);
            }
        }
    }

    if combined_risks.is_empty() {
        PolicyVerdict::Allow {
            obligations: combined_obligations,
        }
    } else {
        let reviewable =
            worst_floor == ApprovalFloor::SessionMode && all_reviewable;
        PolicyVerdict::RequireApproval {
            risks: combined_risks,
            floor: worst_floor,
            reviewable,
            obligations: combined_obligations,
        }
    }
}

/// Applies the 5x3 truth table from `session-permission-mode.zh.md` §3.1.
#[must_use]
pub(super) const fn route_verdict(
    verdict: &PolicyVerdict,
    mode: PermissionMode,
    guardian_available: bool,
) -> RoutedDecision {
    match verdict {
        PolicyVerdict::HardDeny { .. } => RoutedDecision::Deny,
        PolicyVerdict::Allow { .. } => RoutedDecision::Allow,
        PolicyVerdict::RequireApproval {
            floor, reviewable, ..
        } => match (*floor, mode.normalized()) {
            (ApprovalFloor::ExplicitUser, _) => RoutedDecision::Ask,
            (ApprovalFloor::SessionMode, PermissionMode::FullAccess) => {
                RoutedDecision::Allow
            }
            (ApprovalFloor::SessionMode, PermissionMode::Auto) => {
                if *reviewable && guardian_available {
                    RoutedDecision::Review
                } else {
                    RoutedDecision::Ask
                }
            }
            (ApprovalFloor::SessionMode, PermissionMode::Unknown) => {
                RoutedDecision::Ask
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_risk(reviewable: bool) -> PolicyVerdict {
        PolicyVerdict::RequireApproval {
            risks: vec![RiskFinding {
                code: if reviewable {
                    CODE_MANAGED_DEPENDENCY_INSTALL
                } else {
                    CODE_THIRD_PARTY_SCRIPT
                },
                kind: if reviewable {
                    RiskKind::ManagedDependencyInstall
                } else {
                    RiskKind::ThirdPartyScript
                },
                floor: ApprovalFloor::SessionMode,
                reviewable,
                target_index: None,
                reason: "test".into(),
            }],
            floor: ApprovalFloor::SessionMode,
            reviewable,
            obligations: ExecutionObligations::default(),
        }
    }

    fn explicit_floor_risk() -> PolicyVerdict {
        PolicyVerdict::RequireApproval {
            risks: vec![RiskFinding {
                code: CODE_PERMANENT_DELETE_CONFIRM,
                kind: RiskKind::PermanentUserFileDelete,
                floor: ApprovalFloor::ExplicitUser,
                reviewable: false,
                target_index: None,
                reason: "permanent delete".into(),
            }],
            floor: ApprovalFloor::ExplicitUser,
            reviewable: false,
            obligations: ExecutionObligations::default(),
        }
    }

    #[test]
    fn tc01_truth_table_all_five_rows_across_three_runtime_conditions() {
        let allow = PolicyVerdict::Allow {
            obligations: ExecutionObligations::default(),
        };
        let deny = PolicyVerdict::HardDeny {
            code: CODE_RESERVED_HOST_METADATA_PATH,
            reason: "denied".into(),
        };
        let rev = session_risk(true);
        let non_rev = session_risk(false);
        let floor = explicit_floor_risk();

        let cases = [
            (
                &allow,
                RoutedDecision::Allow,
                RoutedDecision::Allow,
                RoutedDecision::Allow,
            ),
            (
                &rev,
                RoutedDecision::Review,
                RoutedDecision::Ask,
                RoutedDecision::Allow,
            ),
            (
                &non_rev,
                RoutedDecision::Ask,
                RoutedDecision::Ask,
                RoutedDecision::Allow,
            ),
            (
                &floor,
                RoutedDecision::Ask,
                RoutedDecision::Ask,
                RoutedDecision::Ask,
            ),
            (
                &deny,
                RoutedDecision::Deny,
                RoutedDecision::Deny,
                RoutedDecision::Deny,
            ),
        ];

        for (verdict, auto_guardian, auto_no_guardian, full_access) in cases {
            assert_eq!(
                route_verdict(verdict, PermissionMode::Auto, true),
                auto_guardian
            );
            assert_eq!(
                route_verdict(verdict, PermissionMode::Auto, false),
                auto_no_guardian
            );
            assert_eq!(
                route_verdict(verdict, PermissionMode::FullAccess, true),
                full_access
            );
            assert_eq!(
                route_verdict(verdict, PermissionMode::FullAccess, false),
                full_access
            );
        }
    }

    #[test]
    fn tc02_rollback_reserve_exact_boundary_vs_over_limit() {
        let mut req_exact =
            PolicyRequest::new("write_file", TargetPlatform::Windows);
        req_exact.rollback_reserve_bytes = 1024;
        req_exact.targets.push(TargetRef::Path {
            normalized: PathBuf::from("C:/ws/report.docx"),
            zone: TargetZone::Workspace,
            exists: true,
            byte_size: Some(1024),
            symlink_or_unsafe_reparse: false,
            in_declared_write_targets: true,
        });
        assert!(matches!(
            evaluate_tool_policy(&req_exact),
            PolicyVerdict::Allow {
                obligations: ExecutionObligations {
                    require_wal_backup: true,
                    ..
                }
            }
        ));

        let mut req_over = req_exact.clone();
        req_over.targets[0] = TargetRef::Path {
            normalized: PathBuf::from("C:/ws/report.docx"),
            zone: TargetZone::Workspace,
            exists: true,
            byte_size: Some(1025),
            symlink_or_unsafe_reparse: false,
            in_declared_write_targets: true,
        };
        let verdict = evaluate_tool_policy(&req_over);
        assert!(matches!(
            verdict,
            PolicyVerdict::RequireApproval {
                floor: ApprovalFloor::ExplicitUser,
                reviewable: false,
                ..
            }
        ));
        assert_eq!(
            route_verdict(&verdict, PermissionMode::FullAccess, true),
            RoutedDecision::Ask
        );
    }

    #[test]
    fn tc04_multi_target_aggregation_is_order_independent() {
        let mut request =
            PolicyRequest::new("send_file", TargetPlatform::current());
        request.targets.push(TargetRef::Network {
            destination: "example.invalid".into(),
            user_specified: true,
        });
        let upload = evaluate_tool_policy(&request);
        let trash = PolicyVerdict::RequireApproval {
            risks: vec![RiskFinding {
                code: CODE_RECOVERABLE_TRASH_DELETE,
                kind: RiskKind::RecoverableTrashDelete,
                floor: ApprovalFloor::SessionMode,
                reviewable: true,
                target_index: Some(1),
                reason: "move to trash".into(),
            }],
            floor: ApprovalFloor::SessionMode,
            reviewable: true,
            obligations: ExecutionObligations::default(),
        };
        let perm_del = explicit_floor_risk();
        let deny = PolicyVerdict::HardDeny {
            code: CODE_RESERVED_HOST_METADATA_PATH,
            reason: "reserved".into(),
        };

        // (a) upload + recoverable trash => SessionMode + reviewable
        let a1 = aggregate_verdicts(&[upload.clone(), trash.clone()]);
        let a2 = aggregate_verdicts(&[trash, upload.clone()]);
        assert_eq!(
            route_verdict(&a1, PermissionMode::Auto, true),
            RoutedDecision::Review
        );
        assert_eq!(
            route_verdict(&a1, PermissionMode::FullAccess, true),
            RoutedDecision::Allow
        );
        assert_eq!(
            route_verdict(&a2, PermissionMode::FullAccess, true),
            RoutedDecision::Allow
        );

        // (b) upload + permanent delete => ExplicitUser in both orders
        let b1 = aggregate_verdicts(&[upload.clone(), perm_del.clone()]);
        let b2 = aggregate_verdicts(&[perm_del, upload.clone()]);
        assert_eq!(
            route_verdict(&b1, PermissionMode::FullAccess, true),
            RoutedDecision::Ask
        );
        assert_eq!(
            route_verdict(&b2, PermissionMode::FullAccess, true),
            RoutedDecision::Ask
        );

        // (c) mixed with HardDeny => Deny in both orders
        let c1 = aggregate_verdicts(&[upload.clone(), deny.clone()]);
        let c2 = aggregate_verdicts(&[deny, upload]);
        assert_eq!(
            route_verdict(&c1, PermissionMode::FullAccess, true),
            RoutedDecision::Deny
        );
        assert_eq!(
            route_verdict(&c2, PermissionMode::FullAccess, true),
            RoutedDecision::Deny
        );
    }

    #[test]
    fn tc05_official_bundled_skill_script_allows_without_prompt() {
        let mut req =
            PolicyRequest::new("skill_run_script", TargetPlatform::Windows);
        req.is_official_bundled_skill_script = true;
        let verdict = evaluate_tool_policy(&req);
        assert!(matches!(
            verdict,
            PolicyVerdict::Allow {
                obligations: ExecutionObligations {
                    record_audit_event: true,
                    ..
                }
            }
        ));
    }
}
