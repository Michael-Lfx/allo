//! Work-level status reconciliation, UI-decoupled cancellation, card actions, and graceful shutdown.

use std::sync::Arc;

use super::Engine;

mod board_projection;
mod card_actions;
mod card_resolution;
mod dependency_gate;
mod execution_authority;
mod lifecycle_runner;
mod memory_probe;
mod mutation_guard;
#[cfg(test)]
pub(super) use self::mutation_guard::build_guarded_write_hook;
mod pool_scheduler;
mod resume_planner;
mod revision_reconcile;
pub(super) mod revision_targets;
mod runtime_maintenance;
#[cfg(test)]
mod runtime_store_contract_tests;
mod shutdown_controls;
mod work_pool;
#[cfg(test)]
mod work_pool_tests;
mod work_queue_sync;

pub(super) use self::board_projection::{
    build_offline_work_contracts, compute_board_work_contracts_from_records,
};
pub(super) use self::dependency_gate::{
    DependencyContext, DependencyValidatingCommitter, PredecessorReadiness,
    deliverable_from_label, effective_receipt_dependency, evaluate_predecessor,
    receipt_matches_submission, recover_session_deliveries,
    revision_source_dependency,
};
pub(super) use self::mutation_guard::{
    IrreversibleBypassCheck, LatestVerifyRef, OfficeGateContext,
    TaskWalEntries, build_permitted_write_hook,
    collect_latest_session_undo_targets,
    collect_latest_session_undo_targets_from_wals,
    collect_undo_targets_for_task, collect_undo_targets_from_wal,
    evaluate_live_freshness, execute_verified_rollback,
    execute_verified_rollback_preserving_conflicts,
    normalize_irreversible_bypass_key, now_ms_i64, relative_to_workspace,
    reserved_flowy_write_denial, resolve_report_artifact_path,
    verify_all_office_mutations,
};
pub use self::mutation_guard::{VerifiedSummaryContext, VerifiedUndoTarget};
pub(super) use self::revision_reconcile::{
    confirmed_card_resume, latest_session_submission_id,
    reconcile_partial_work_after_override, reconcile_partial_work_for_revision,
    submission_committed_in_session,
};
pub(super) use self::runtime_maintenance::{
    collect_host_workspace_roots, run_boot_recovery_with_guard,
    run_post_undo_housekeeping,
};
#[cfg(test)]
pub(super) use self::work_pool::MemoryPressureProbe;
pub(super) use self::work_pool::{
    LEGACY_CARD_RESUME_SCOPE_PREFIX, WorkPoolCoordinator, WorkSlotLease,
    evaluate_host_terminal_done, is_deterministic_office_extension,
    issue_task_business_write,
};

type ReapTarget = (Arc<Engine>, String);
