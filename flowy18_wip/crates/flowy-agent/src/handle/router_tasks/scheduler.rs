//! Durable read-only batches. Only explicit tool calls create these roles.
//! Each wake rechecks the active scope. Existing reservations can only
//! reconcile their own receipt, never enqueue a second worker.
use super::{RouterTaskDraft, RouterTaskRole, StoreError, TurnScope};
use crate::handle::{AgentRuntime, lock};
use flowy_agent_core::WorkAccessMode;
use flowy_agent_store::{AssignmentPhase, ContentDigest};
use std::sync::{Arc, atomic::Ordering};

pub(super) const SLOT: &str = "scheduled-read-v1";

fn role(
    grant: &str,
    key: &str,
    title: &str,
    acceptance: &str,
) -> RouterTaskRole {
    let operation = format!("{}:{grant}{key}", grant.len());
    RouterTaskRole {
        slot_key: SLOT.into(),
        required: true,
        operation_key: ContentDigest::from_bytes(operation.as_bytes()).to_hex(),
        brief: format!("{title}\n{acceptance}"),
        access_mode: WorkAccessMode::ReadOnly,
        target_work_id: None,
        expected_files: Vec::new(),
    }
}

impl AgentRuntime {
    pub(in crate::handle) fn schedule_plan(
        self: &Arc<Self>,
        root: &str,
        grant: &str,
        items: &[RouterTaskDraft],
        expected: &TurnScope,
    ) -> Result<usize, &'static str> {
        let count = self.with_router_tasks(
            root,
            Some(grant),
            None,
            |store, scope, turn| {
                if &turn != expected {
                    return Err(StoreError::RouterTaskConflict);
                }
                let roles = items
                    .iter()
                    .map(|t| {
                        role(grant, &t.item_key, &t.title, &t.acceptance)
                            .draft(grant)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let saved =
                    store.save_scheduled_tasks(scope, grant, items, &roles)?;
                self.state.router_tasks_changed();
                Ok(saved.len())
            },
        )?;
        self.kick_autonomous_drain();
        Ok(count)
    }

    /// None is idle. A wake during a pass requests one more scan. Never hold
    /// this mutex across dispatch, database access or a nested queue wake.
    pub(in crate::handle) fn wake_plans(self: &Arc<Self>) {
        if !self.state.autonomous_drain.load(Ordering::Acquire)
            || self.is_initializing()
        {
            return;
        }
        {
            let mut pass = lock(&self.state.plan_pass);
            if pass.replace(true).is_some() {
                return;
            }
        }
        let host = Arc::clone(self);
        self.runtime.spawn_blocking(move || {
            loop {
                *lock(&host.state.plan_pass) = Some(false);
                if host.state.autonomous_drain.load(Ordering::Acquire)
                    && let Err(reason) = host.refill_plans()
                {
                    tracing::debug!(reason, "Plan scan deferred");
                }
                let mut pass = lock(&host.state.plan_pass);
                if *pass != Some(true) {
                    *pass = None;
                    drop(pass);
                    break;
                }
            }
        });
    }

    pub(in crate::handle::router_tasks) fn refill_plans(
        self: &Arc<Self>,
    ) -> Result<(), &'static str> {
        let Some(root) = self.active_session_id() else {
            return Ok(());
        };
        if !self.can_execute_router(&root) {
            return Ok(());
        }
        let mut cursor = None;
        loop {
            let batch =
                self.with_router_tasks(&root, None, None, |db, scope, _| {
                    if cursor.is_none() && !db.has_scheduled_tasks(scope)? {
                        return Ok(None);
                    }
                    let page =
                        db.router_task_page(scope, cursor.as_ref(), 256)?;
                    let rows = db.page_assignments(scope, &page, &[])?;
                    Ok(Some((page, rows)))
                })?;
            let Some((page, rows)) = batch else {
                return Ok(());
            };
            for task in &page.tasks {
                let Some(row) = rows.iter().find(|r| {
                    r.task_id == task.task_id
                        && r.slot_key == SLOT
                        && r.goal_rev == task.goal_rev
                        && r.grant_id == task.plan_key
                        && r.replaces_id.is_none()
                        && !r.ready
                        && r.outcome.is_none()
                        && matches!(
                            r.phase,
                            AssignmentPhase::Prepared
                                | AssignmentPhase::Reserved
                                | AssignmentPhase::Bound
                        )
                }) else {
                    continue;
                };
                let draft = role(
                    &row.grant_id,
                    &task.item_key,
                    &task.title,
                    &task.acceptance,
                );
                // The assignment fingerprint and its frozen prerequisites are
                // checked again inside the durable dispatch path. A blocked
                // predecessor must not starve other independent tasks.
                if let Err(reason) = self.dispatch_router_assignment(
                    &root,
                    &row.grant_id,
                    &row.assignment_id,
                    &draft,
                ) {
                    if reason == "WORK_QUEUE_FULL" {
                        return Ok(());
                    }
                    tracing::debug!(
                        reason,
                        "Scheduled role awaiting eligibility or receipt reconciliation"
                    );
                }
            }
            cursor = page.next;
            if cursor.is_none() {
                return Ok(());
            }
        }
    }
}
