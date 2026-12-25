//! Synchronous short write transactions for queues, scopes, approval tickets, and quota.

use std::fmt;
use std::time::Duration;

use flowy_core::monotonic_clock::{MonotonicClock, MonotonicDeadline};
use rusqlite::{OptionalExtension, Transaction, params};

use super::persistence_records::{
    ApprovalConsumeOutcome, ApprovalTicketRecord, ApprovalTicketStatus,
    QuotaReservationKind, TaskScopeRecord, WorkQueueItem, WorkQueueStatus,
    query_approval_ticket, read_work_queue_row,
};
use super::unified_intake::{LEGACY_SCOPE, bump_visible_revision_in_tx};
use crate::capability::{ActionReversibility, HostImmutableConfig};
use crate::ids::{BootId, TaskId, TicketId, WorkSlotId};
use crate::store_error::{StoreError, StoreResult};
use crate::{
    AttemptId, ContentDigest, IntakeDraft, IntakeKind, IntakeStatus, ReceiptId,
};

/// Synchronous short-lived write transaction handle yielded by [`super::RuntimeStore::with_short_write_tx`].
pub struct ShortWriteTx<'a> {
    pub(crate) tx: Transaction<'a>,
    boot_id: &'a BootId,
    pub(super) config: &'a HostImmutableConfig,
}

impl fmt::Debug for ShortWriteTx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShortWriteTx")
            .field("boot_id", &self.boot_id)
            .finish_non_exhaustive()
    }
}

impl<'a> ShortWriteTx<'a> {
    pub(super) const fn new(
        tx: Transaction<'a>,
        boot_id: &'a BootId,
        config: &'a HostImmutableConfig,
    ) -> Self {
        Self {
            tx,
            boot_id,
            config,
        }
    }

    pub(super) fn commit(self) -> StoreResult<()> {
        self.tx.commit().map_err(StoreError::from_sqlite)
    }

    /// Enqueues a new pending work item, failing closed when the bounded queue limit (16) is full.
    pub fn enqueue_work(&mut self, item: &WorkQueueItem) -> StoreResult<()> {
        if item.status != WorkQueueStatus::Queued
            || item.assigned_slot.is_some()
        {
            return Err(StoreError::InvalidIdentifier {
                kind: "WorkQueueItem",
                reason:
                    "enqueue_work requires status=queued and assigned_slot=None"
                        .to_owned(),
            });
        }
        let draft = IntakeDraft {
            receipt_id: ReceiptId::new(item.task_id.as_str())?,
            kind: IntakeKind::Work,
            root_session_id: item.session_id.to_string(),
            scope_key: LEGACY_SCOPE.to_owned(),
            request_key: item.task_id.to_string(),
            payload_body: item.payload_json.clone(),
            board_task_id: None,
            assignment_id: None,
            operation_key: None,
            goal_rev: 1,
            priority: item.priority,
            session_id: Some(item.session_id.clone()),
            initial_status: IntakeStatus::Queued,
            available_at_ms: item.created_at_ms,
            now_ms: item.created_at_ms,
        };
        let digest = ContentDigest::from_bytes(item.payload_json.as_bytes());
        if !matches!(
            super::RuntimeStore::insert_intake(
                self,
                &draft,
                &digest,
                i64::try_from(item.payload_json.len()).unwrap_or(i64::MAX),
                1
            )?,
            super::AcceptOutcome::Accepted(_)
        ) {
            return Err(StoreError::RouterTaskConflict);
        }
        Ok(())
    }

    pub(super) fn ensure_queue_has_capacity(&self) -> StoreResult<()> {
        let limit = self.config.security().max_queued_work();
        let queued_count: i64 = self
            .tx
            .query_row(
                "SELECT COUNT(*) FROM unified_intake WHERE kind='work' AND status IN ('prepared','queued')",
                [],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        if queued_count >= i64::try_from(limit).unwrap_or(i64::MAX) {
            return Err(StoreError::QueueFull { limit });
        }
        Ok(())
    }

    /// Atomically claims the highest-priority oldest queued work item onto `slot`.
    ///
    /// Returns `Ok(None)` if `slot` already owns a running task or the queue is empty.
    pub fn claim_next_queued_work(
        &mut self,
        slot: WorkSlotId,
        now_ms: i64,
    ) -> StoreResult<Option<WorkQueueItem>> {
        let id=self.tx.query_row("SELECT receipt_id FROM unified_intake WHERE kind='work' AND scope_key=?1 AND status='queued' AND assignment_id IS NULL ORDER BY priority DESC,created_at_ms,rowid LIMIT 1",[LEGACY_SCOPE],|row|row.get::<_,String>(0)).optional()?;
        match id {
            Some(raw) => self.claim_specific_queued_work(
                &TaskId::new(raw)?,
                slot,
                now_ms,
            ),
            None => Ok(None),
        }
    }

    /// The low-level queue API is isolated from all host and assignment receipts.
    pub fn claim_specific_queued_work(
        &mut self,
        target: &TaskId,
        slot: WorkSlotId,
        now_ms: i64,
    ) -> StoreResult<Option<WorkQueueItem>> {
        let changed=self.tx.execute("UPDATE unified_intake SET status='running',assigned_slot=?1,updated_at_ms=?2,
                attempt_id=?3,lease_until_ms=?4,attempts=attempts+1
                WHERE receipt_id=?5 AND scope_key=?6 AND kind='work' AND assignment_id IS NULL AND status='queued'
                AND NOT EXISTS(SELECT 1 FROM unified_intake WHERE assigned_slot=?1 AND status IN ('running','claimed'))",
                params![slot.as_u8(),now_ms,AttemptId::generate().as_str(),i64::MAX,target.as_str(),LEGACY_SCOPE])?;
        if changed == 0 {
            return Ok(None);
        }
        bump_visible_revision_in_tx(&self.tx, now_ms)?;
        let item = self.tx.query_row(
            &format!(
                "{} AND u.receipt_id=?1",
                super::read_queries::SELECT_WORK
            ),
            [target.as_str()],
            read_work_queue_row,
        )??;
        Ok(Some(item))
    }

    /// Updates a work item's lifecycle status and timestamp.
    ///
    /// Transitions into `Running` must go through [`Self::claim_next_queued_work`];
    /// transitions back into `Queued` enforce the bounded queue cap and clear `assigned_slot`.
    pub fn update_work_status(
        &mut self,
        task_id: &TaskId,
        status: WorkQueueStatus,
        now_ms: i64,
    ) -> StoreResult<bool> {
        if status == WorkQueueStatus::Running {
            return Err(StoreError::InvalidIdentifier {
                kind: "WorkQueueStatus",
                reason:
                    "use claim_next_queued_work to transition a task to running"
                        .to_owned(),
            });
        }

        let existing_status: Option<String> = self
            .tx
            .query_row(
                "SELECT status FROM unified_intake WHERE receipt_id=?1 AND scope_key=?2 AND kind='work' AND assignment_id IS NULL",
                params![task_id.as_str(),LEGACY_SCOPE],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;

        let Some(current_raw) = existing_status else {
            return Ok(false);
        };
        let current = WorkQueueStatus::from_db_str(&current_raw)?;

        // Once a work item is durably cancelled, late settlements or retries
        // must never resurrect or overwrite it.
        if current == WorkQueueStatus::Cancelled
            && status != WorkQueueStatus::Cancelled
        {
            return Ok(false);
        }

        if status == WorkQueueStatus::Queued
            && current != WorkQueueStatus::Queued
        {
            self.ensure_queue_has_capacity()?;
        }
        let affected=self.tx.execute("UPDATE unified_intake SET status=?1,updated_at_ms=?2,assigned_slot=NULL,lease_until_ms=NULL WHERE receipt_id=?3 AND scope_key=?4",
            params![status.as_db_str(),now_ms,task_id.as_str(),LEGACY_SCOPE])?;
        bump_visible_revision_in_tx(&self.tx, now_ms)?;
        Ok(affected > 0)
    }

    /// Registers a persisted task workspace/resource scope binding.
    pub fn register_task_scope(
        &mut self,
        scope: &TaskScopeRecord,
    ) -> StoreResult<()> {
        self.tx
            .execute(
                "INSERT INTO task_scopes (
                    scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    scope.scope_id.as_str(),
                    scope.task_id.as_str(),
                    scope.resource_kind.as_db_str(),
                    &scope.root_locator,
                    &scope.members_json,
                    scope.created_at_ms,
                ],
            )
            .map_err(StoreError::from_sqlite)?;
        Ok(())
    }

    /// Issues a single-use approval ticket whose TTL is bounded by host policy and [`MonotonicClock`].
    pub fn issue_approval_ticket(
        &mut self,
        ticket_id: TicketId,
        task_id: TaskId,
        action_kind: &str,
        reversibility: ActionReversibility,
        clock: &dyn MonotonicClock,
        ttl: Duration,
    ) -> StoreResult<ApprovalTicketRecord> {
        let max_ttl =
            Duration::from_secs(self.config.security().approval_ttl_secs());
        if ttl < Duration::from_millis(1) || ttl > max_ttl {
            return Err(StoreError::InvalidIdentifier {
                kind: "ApprovalTicketTtl",
                reason: format!(
                    "ttl {}ms must be within 1ms..={}ms",
                    ttl.as_millis(),
                    max_ttl.as_millis()
                ),
            });
        }

        let issued = clock.now();
        let deadline = MonotonicDeadline::after(issued, ttl);
        let issued_mono_ms = issued.as_millis();
        let expires_mono_ms = deadline.expires_at().as_millis();
        let issued_db = i64::try_from(issued_mono_ms).map_err(|_| {
            StoreError::InvalidIdentifier {
                kind: "ApprovalTicketTimestamp",
                reason: "issued monotonic timestamp overflows i64".to_owned(),
            }
        })?;
        let expires_db = i64::try_from(expires_mono_ms).map_err(|_| {
            StoreError::InvalidIdentifier {
                kind: "ApprovalTicketTimestamp",
                reason: "expires monotonic timestamp overflows i64".to_owned(),
            }
        })?;

        self.tx
            .execute(
                "INSERT INTO approval_tickets (
                    ticket_id, task_id, action_kind, reversibility, boot_id,
                    issued_mono_ms, expires_mono_ms, status, consumed_at_mono_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', NULL)",
                params![
                    ticket_id.as_str(),
                    task_id.as_str(),
                    action_kind,
                    reversibility.as_db_str(),
                    self.boot_id.as_str(),
                    issued_db,
                    expires_db,
                ],
            )
            .map_err(StoreError::from_sqlite)?;

        Ok(ApprovalTicketRecord {
            ticket_id,
            task_id,
            action_kind: action_kind.to_owned(),
            reversibility,
            boot_id: self.boot_id.clone(),
            issued_mono_ms,
            expires_mono_ms,
            status: ApprovalTicketStatus::Pending,
            consumed_at_mono_ms: None,
        })
    }

    /// Atomically evaluates and updates a pending approval ticket without rolling back
    /// terminal state transitions (`expired` / `invalidated_restart`).
    pub fn try_consume_approval_ticket(
        &mut self,
        ticket_id: &TicketId,
        clock: &dyn MonotonicClock,
    ) -> StoreResult<ApprovalConsumeOutcome> {
        let Some(mut record) = query_approval_ticket(&self.tx, ticket_id)?
        else {
            return Ok(ApprovalConsumeOutcome::NotFound);
        };

        match record.status {
            ApprovalTicketStatus::Consumed => {
                return Ok(ApprovalConsumeOutcome::AlreadyConsumed);
            }
            ApprovalTicketStatus::Expired => {
                return Ok(ApprovalConsumeOutcome::Expired);
            }
            ApprovalTicketStatus::InvalidatedRestart => {
                return Ok(ApprovalConsumeOutcome::InvalidatedByRestart);
            }
            ApprovalTicketStatus::Pending => {}
        }

        if record.boot_id != *self.boot_id {
            self.tx
                .execute(
                    "UPDATE approval_tickets SET status = 'invalidated_restart'
                     WHERE ticket_id = ?1 AND status = 'pending'",
                    params![ticket_id.as_str()],
                )
                .map_err(StoreError::from_sqlite)?;
            return Ok(ApprovalConsumeOutcome::InvalidatedByRestart);
        }

        let now_ms = clock.now().as_millis();
        if now_ms < record.issued_mono_ms || now_ms >= record.expires_mono_ms {
            self.tx
                .execute(
                    "UPDATE approval_tickets SET status = 'expired'
                     WHERE ticket_id = ?1 AND status = 'pending'",
                    params![ticket_id.as_str()],
                )
                .map_err(StoreError::from_sqlite)?;
            return Ok(ApprovalConsumeOutcome::Expired);
        }

        let now_db = i64::try_from(now_ms).map_err(|_| {
            StoreError::InvalidIdentifier {
                kind: "ApprovalTicketTimestamp",
                reason: "consumed monotonic timestamp overflows i64".to_owned(),
            }
        })?;
        let affected = self
            .tx
            .execute(
                "UPDATE approval_tickets
                 SET status = 'consumed', consumed_at_mono_ms = ?1
                 WHERE ticket_id = ?2 AND status = 'pending' AND boot_id = ?3",
                params![now_db, ticket_id.as_str(), self.boot_id.as_str()],
            )
            .map_err(StoreError::from_sqlite)?;

        if affected != 1 {
            return Ok(ApprovalConsumeOutcome::AlreadyConsumed);
        }

        record.status = ApprovalTicketStatus::Consumed;
        record.consumed_at_mono_ms = Some(now_ms);
        Ok(ApprovalConsumeOutcome::Consumed(record))
    }

    /// Marks every `pending` approval ticket issued under a different `boot_id` as invalidated.
    pub fn invalidate_pre_restart_tickets(&mut self) -> StoreResult<usize> {
        let affected = self
            .tx
            .execute(
                "UPDATE approval_tickets
                 SET status = 'invalidated_restart'
                 WHERE status = 'pending' AND boot_id <> ?1",
                params![self.boot_id.as_str()],
            )
            .map_err(StoreError::from_sqlite)?;
        Ok(affected)
    }

    /// Atomically reserves storage quota, keeping `rollback_reserve_bytes` permanently isolated.
    pub fn reserve_quota_bytes(
        &mut self,
        kind: QuotaReservationKind,
        bytes: u64,
        now_ms: i64,
    ) -> StoreResult<()> {
        let (total_limit, rollback_reserve, used_regular, used_rollback): (
            i64,
            i64,
            i64,
            i64,
        ) = self
            .tx
            .query_row(
                "SELECT total_limit_bytes, rollback_reserve_bytes,
                            used_regular_bytes, used_rollback_bytes
                     FROM quota_ledger WHERE ledger_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(StoreError::from_sqlite)?;

        let total_limit = total_limit.max(0) as u64;
        let rollback_reserve = rollback_reserve.max(0) as u64;
        let used_regular = used_regular.max(0) as u64;
        let used_rollback = used_rollback.max(0) as u64;

        match kind {
            QuotaReservationKind::Regular => {
                let regular_cap = total_limit.saturating_sub(rollback_reserve);
                let available = regular_cap.saturating_sub(used_regular);
                if bytes > available {
                    return Err(StoreError::QuotaExceeded {
                        requested_bytes: bytes,
                        available_bytes: available,
                    });
                }
                let updated = used_regular.saturating_add(bytes);
                self.tx
                    .execute(
                        "UPDATE quota_ledger SET used_regular_bytes = ?1, updated_at_ms = ?2
                         WHERE ledger_id = 1",
                        params![
                            i64::try_from(updated).unwrap_or(i64::MAX),
                            now_ms
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }
            QuotaReservationKind::RollbackPinned => {
                let available = rollback_reserve.saturating_sub(used_rollback);
                if bytes > available {
                    return Err(StoreError::QuotaExceeded {
                        requested_bytes: bytes,
                        available_bytes: available,
                    });
                }
                let updated = used_rollback.saturating_add(bytes);
                self.tx
                    .execute(
                        "UPDATE quota_ledger SET used_rollback_bytes = ?1, updated_at_ms = ?2
                         WHERE ledger_id = 1",
                        params![
                            i64::try_from(updated).unwrap_or(i64::MAX),
                            now_ms
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }
        }
        Ok(())
    }
}
