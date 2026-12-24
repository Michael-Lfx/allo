//! Atomic SQLite `work_queue` claim, out-of-order bypass, and non-poisoning
//! settlement synchronization for [`super::work_pool::WorkPoolCoordinator`].

use std::path::Path;

use flowy_agent_store::{
    RuntimeStore, SessionId, StoreError, StoreResult, TaskId, TaskResourceKind,
    TaskScopeId, TaskScopeRecord, WorkQueueItem, WorkQueueStatus, WorkSlotId,
};

/// Enqueues a task + optional filesystem `TaskScopeRecord` inside one short tx.
pub(super) fn enqueue_task_in_store(
    store: &RuntimeStore,
    task_id: &str,
    session_id: &str,
    workspace_root: Option<&Path>,
    payload_json: String,
    now: i64,
    scope_created_at_ms: i64,
) -> StoreResult<()> {
    let (item, scope) = queue_records(
        task_id,
        session_id,
        workspace_root,
        payload_json,
        now,
        scope_created_at_ms,
    )?;
    store.with_short_write_tx(|tx| {
        tx.enqueue_work(&item)?;
        if let Some(scope_rec) = &scope {
            tx.register_task_scope(scope_rec)?;
        }
        Ok(())
    })
}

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

/// Atomically claims `target` from SQLite `work_queue` onto `slot` without
/// mutating any skipped or blocked head rows.
pub(super) fn claim_target_work_in_tx(
    store: &RuntimeStore,
    target: &TaskId,
    slot: WorkSlotId,
    now: i64,
) -> StoreResult<bool> {
    let Some(item) = store.get_work_item(target)? else {
        return Ok(false);
    };
    if item.status != WorkQueueStatus::Queued {
        return Ok(item.status == WorkQueueStatus::Running);
    }
    let claimed = store.with_short_write_tx(|tx| {
        tx.claim_specific_queued_work(target, slot, now)
    })?;
    Ok(claimed.is_some())
}

/// Updates a tracked task's status in SQLite `work_queue`.
///
/// When transitioning a `Running` task back to `Queued` fails with
/// [`StoreError::QueueFull`] (queue already saturated at 16/16), falls back to
/// `Failed` so the SQLite `assigned_slot` is never left permanently poisoned as
/// `Running` while `AcceptanceQueue` tracks retry scheduling.
pub(super) fn settle_work_status_in_store(
    store: &RuntimeStore,
    tid: &TaskId,
    status: WorkQueueStatus,
    now: i64,
) {
    let res = store.with_short_write_tx(|tx| {
        let _ = tx.update_work_status(tid, status, now)?;
        Ok(())
    });
    if status == WorkQueueStatus::Queued
        && matches!(res, Err(StoreError::QueueFull { .. }))
    {
        if let Err(err) = store.with_short_write_tx(|tx| {
            let _ = tx.update_work_status(tid, WorkQueueStatus::Failed, now)?;
            Ok(())
        }) {
            tracing::error!(
                target: "flowy.storage",
                task_id = %tid,
                error = %err,
                "failed fallback status update to Failed after QueueFull"
            );
        }
    } else if let Err(err) = res {
        tracing::error!(
            target: "flowy.storage",
            task_id = %tid,
            error = %err,
            "failed to settle work_queue status"
        );
    }
}

/// Reconciles `tid` to `status` ONLY if SQLite currently holds a non-terminal
/// status (`Queued` or `Running`). Already-terminal rows (`Completed`, `Failed`,
/// `Cancelled`) are left untouched so periodic drain reconciliation never
/// overwrites a host-verified `Failed` status back to `Completed` and avoids
/// redundant SQLite write transactions on historical receipts.
pub(super) fn reconcile_non_terminal_status_in_store(
    store: &RuntimeStore,
    tid: &TaskId,
    status: WorkQueueStatus,
    now: i64,
) {
    let item = match store.get_work_item(tid) {
        Ok(Some(item)) => item,
        Ok(None) => return,
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                task_id = %tid,
                error = %err,
                "failed to read work_queue item before non-terminal reconcile"
            );
            return;
        }
    };
    if matches!(
        item.status,
        WorkQueueStatus::Queued | WorkQueueStatus::Running
    ) {
        settle_work_status_in_store(store, tid, status, now);
    }
}

/// Reconciles `tid` to `status` ONLY if SQLite currently still holds
/// `WorkQueueStatus::Running`. Already-settled (`Queued`, `Completed`, `Failed`,
/// `Cancelled`) rows are left untouched so fallback slot release can free any
/// stuck `running` slot without clobbering concurrent cancellation or terminal state.
pub(super) fn reconcile_running_status_in_store(
    store: &RuntimeStore,
    tid: &TaskId,
    status: WorkQueueStatus,
    now: i64,
) {
    let item = match store.get_work_item(tid) {
        Ok(Some(item)) => item,
        Ok(None) => return,
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                task_id = %tid,
                error = %err,
                "failed to read work_queue item before running reconcile"
            );
            return;
        }
    };
    if item.status == WorkQueueStatus::Running {
        settle_work_status_in_store(store, tid, status, now);
    }
}

/// Marks every valid task ID as `Cancelled` inside one short SQLite transaction.
pub(super) fn cancel_tasks_in_store(
    store: &RuntimeStore,
    ids: &[TaskId],
    now: i64,
) -> StoreResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    store.with_short_write_tx(|tx| {
        for tid in ids {
            let _ =
                tx.update_work_status(tid, WorkQueueStatus::Cancelled, now)?;
        }
        Ok(())
    })
}

/// Returns `true` iff `tid` is currently persisted in SQLite `work_queue` with
/// status `Queued`.
pub(super) fn is_task_queued_in_store(
    store: &RuntimeStore,
    tid: &TaskId,
) -> bool {
    match store.get_work_item(tid) {
        Ok(Some(item)) => item.status == WorkQueueStatus::Queued,
        Ok(None) => false,
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                task_id = %tid,
                error = %err,
                "failed to query work_queue item queued state"
            );
            false
        }
    }
}

/// Clears orphaned `status = 'running'` rows left behind by a crashed process
/// (or any row not backed by an active in-process slot claim), transitioning
/// them to `Queued` if still live in `AcceptanceQueue` (falling back to
/// `Failed` if queue is saturated) or `Failed` otherwise, freeing `assigned_slot`.
pub(super) fn reconcile_orphaned_running_in_store(
    store: &RuntimeStore,
    active_task_ids: &std::collections::HashSet<String>,
    queued_in_acceptance: &std::collections::BTreeSet<String>,
    now: i64,
) -> StoreResult<usize> {
    let running = store.list_running_work_items()?;
    let mut reconciled = 0_usize;
    for item in running {
        if active_task_ids.contains(item.task_id.as_str()) {
            continue;
        }
        let next = if queued_in_acceptance.contains(item.task_id.as_str()) {
            WorkQueueStatus::Queued
        } else {
            WorkQueueStatus::Failed
        };
        settle_work_status_in_store(store, &item.task_id, next, now);
        reconciled = reconciled.saturating_add(1);
    }
    Ok(reconciled)
}
