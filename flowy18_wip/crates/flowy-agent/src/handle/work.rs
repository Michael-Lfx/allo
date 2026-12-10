//! Work-level status reconciliation, UI-decoupled cancellation, card actions, and graceful shutdown.

use std::sync::Arc;

use super::Engine;

mod board_projection;
mod card_actions;
mod card_resolution;
mod dependency_gate;
mod lifecycle_runner;
mod pool_scheduler;
mod resume_planner;
mod revision_reconcile;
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
    effective_receipt_dependency, evaluate_predecessor,
    recover_session_deliveries,
};
pub(super) use self::revision_reconcile::{
    latest_session_submission_id, reconcile_partial_work_after_override,
    reconcile_partial_work_for_revision, submission_committed_in_session,
};
#[cfg(test)]
pub(super) use self::work_pool::MemoryPressureProbe;
pub(super) use self::work_pool::{
    HostTerminalDecision, WorkPoolCoordinator, WorkSlotLease,
    evaluate_host_terminal_done, issue_task_business_write,
};

type ReapTarget = (Arc<Engine>, String);
