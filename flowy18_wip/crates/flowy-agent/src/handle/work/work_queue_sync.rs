//! Atomic SQLite Work queue record construction and host-leased orphan
//! reconciliation for [`super::work_pool::WorkPoolCoordinator`].

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use flowy_agent_store::{
    HostExecutionLease, IntakeKind, IntakeRecord, IntakeStatus, RuntimeStore,
    SessionId, StoreError, StoreResult, TaskId, TaskResourceKind, TaskScopeId,
    TaskScopeRecord, WorkQueueItem, WorkQueueStatus,
};

pub(super) fn queue_records(
    task_id: &str,
    session_id: &str,
    workspace_root: Option<&Path>,
    payload_json: String,
    now: i64,
    scope_created_at_ms: i64,
) -> StoreResult<(WorkQueueItem, Option<TaskScopeRecord>)> {
    let tid = TaskId::new(task_id)?;
    let sid = SessionId::new(session_id)?;
    let scope = workspace_root.map(|ws| TaskScopeRecord {
        scope_id: TaskScopeId::generate(),
        task_id: tid.clone(),
        resource_kind: TaskResourceKind::Fs,
        root_locator: ws.display().to_string(),
        members_json: "[]".to_owned(),
        created_at_ms: scope_created_at_ms,
    });
    let item = WorkQueueItem {
        task_id: tid,
        session_id: sid,
        task_scope_id: scope.as_ref().map(|rec| rec.scope_id.clone()),
        status: WorkQueueStatus::Queued,
        priority: 0,
        assigned_slot: None,
        payload_json,
        created_at_ms: now,
        updated_at_ms: now,
    };
    Ok((item, scope))
}

pub(super) struct OrphanReconcileFilter<'a> {
    pub(super) active_task_ids: &'a HashSet<String>,
    pub(super) frozen_roots: &'a HashSet<String>,
    pub(super) queued_in_acceptance: &'a BTreeSet<String>,
    pub(super) needs_verification_ids: &'a BTreeSet<String>,
}

/// Reconciles confirmed-orphaned `Claimed`/`Running` Work rows through the
/// host-leased `unified_intake` recovery API, propagating every storage error
/// and counting strictly the rows actually transitioned out of active slots.
pub(super) fn reconcile_orphaned_running_in_store(
    store: &RuntimeStore,
    lease: &HostExecutionLease,
    candidates: &[IntakeRecord],
    filter: &OrphanReconcileFilter<'_>,
    now: i64,
) -> StoreResult<usize> {
    let mut reconciled = 0_usize;
    for row in candidates {
        if row.kind != IntakeKind::Work
            || !matches!(
                row.status,
                IntakeStatus::Claimed | IntakeStatus::Running
            )
        {
            continue;
        }
        let rid = row.receipt_id.as_str();
        if filter.active_task_ids.contains(rid) {
            continue;
        }
        let attempt_id = row.attempt_id.as_ref().ok_or_else(|| {
            StoreError::IntakeConflict {
                reason: format!(
                    "active work intake '{rid}' missing attempt_id during orphan reconcile"
                ),
            }
        })?;
        let force_needs_verification =
            filter.needs_verification_ids.contains(rid);
        let requeue_legacy_at_ms = (row.is_legacy_work_scope()
            && !force_needs_verification
            && !filter.frozen_roots.contains(&row.root_session_id)
            && filter.queued_in_acceptance.contains(rid))
        .then_some(now);
        if store
            .reclaim_orphaned_work_attempt(
                lease,
                &row.receipt_id,
                attempt_id,
                force_needs_verification,
                requeue_legacy_at_ms,
                now,
            )?
            .is_some()
        {
            reconciled = reconciled.saturating_add(1);
        }
    }
    Ok(reconciled)
}
