//! Attempt execution binding, lease renewal, expired-lease reclaim,
//! and terminal settlement short transactions for Schema v8 `unified_intake`.

use rusqlite::{OptionalExtension, params};

use super::{
    ExpectedAttemptRevision, IntakeLeaseRenewRequest, IntakeRecord,
    IntakeSettleRequest, IntakeStatus, bump_visible_revision_in_tx,
    query_intake_by_id, read_scope_control_in_tx, validate_scope_text,
    verify_active_attempt_in_tx,
};
use crate::ids::{AttemptId, ContentDigest, ReceiptId, SessionId};
use crate::sqlite_runtime::RuntimeStore;
use crate::sqlite_runtime::host_execution_lock::HostExecutionLease;
use crate::store_error::{StoreError, StoreResult};

impl RuntimeStore {
    /// Roll back a failed synchronous engine launch. Any external intent prevents a retry.
    pub fn rollback_unstarted_intake(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        attempt_id: &AttemptId,
    ) -> StoreResult<()> {
        self.with_short_write_tx(|tx|{
            lease.verify_in_tx(&tx.tx,self)?;
            let now=self.intake_now_ms(0);
            let active=verify_active_attempt_in_tx(&tx.tx,receipt_id,attempt_id,None,now,"rollback")?;
            let full = match tx.ensure_queue_has_capacity(){
                Ok(())=>false,
                Err(StoreError::QueueFull{..})=>true,
                Err(err)=>return Err(err),
            };
            if active.kind!=super::IntakeKind::Work || tx.tx.execute(
                "UPDATE unified_intake SET status=CASE WHEN ?4 THEN 'failed' ELSE 'queued' END,
                    assigned_slot=NULL,attempt_id=CASE WHEN ?4 THEN attempt_id END,
                    submission_id=CASE WHEN ?4 THEN submission_id END,lease_until_ms=NULL,updated_at_ms=?3
                 WHERE receipt_id=?1 AND attempt_id=?2 AND NOT EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id=?1 AND attempt_id=?2)",
                params![receipt_id.as_str(),attempt_id.as_str(),now,full])? != 1{
                return Err(StoreError::RouterTaskConflict);
            }
            if full {
                tx.tx.execute("UPDATE task_assignments SET outcome='failed',row_rev=row_rev+1 WHERE receipt_id=?1 AND attempt_id=?2 AND phase='bound' AND outcome IS NULL",params![receipt_id.as_str(),attempt_id.as_str()])?;
            }else{
                clear_retry(&tx.tx,&active)?;
            }
            bump_visible_revision_in_tx(&tx.tx,now)?;
            Ok(())
        })
    }

    /// Atomically releases an active ordinary Work attempt back to `Queued`
    /// for a safety-approved retry, preserving the full active-attempt fence,
    /// queue capacity limit, and non-idempotent external-op guard in one short tx.
    pub fn release_work_for_retry(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        attempt_id: &AttemptId,
        goal_rev: u64,
        auth_epoch: u64,
        stop_epoch: u64,
    ) -> StoreResult<()> {
        let goal_rev_db = i64::try_from(goal_rev).unwrap_or(i64::MAX);
        let auth_epoch_db = i64::try_from(auth_epoch).unwrap_or(i64::MAX);
        let stop_epoch_db = i64::try_from(stop_epoch).unwrap_or(i64::MAX);
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(0);
            let active = verify_active_attempt_in_tx(
                &tx.tx,
                receipt_id,
                attempt_id,
                Some(ExpectedAttemptRevision {
                    goal_rev,
                    auth_epoch,
                    stop_epoch,
                }),
                now_ms,
                "release_retry",
            )?;
            if active.kind != super::IntakeKind::Work
                || active.assignment_id.is_some()
            {
                return Err(StoreError::RouterTaskConflict);
            }
            let blocking_ops: i64 = tx
                .tx
                .query_row(
                    "SELECT COUNT(*) FROM external_op_intents
                     WHERE receipt_id = ?1
                       AND state IN ('intent', 'unknown', 'succeeded')",
                    params![receipt_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(StoreError::from_sqlite)?;
            if blocking_ops > 0 {
                return Err(StoreError::IntakeConflict {
                    reason: "cannot requeue work while unresolved or succeeded external op exists"
                        .to_owned(),
                });
            }
            tx.ensure_queue_has_capacity()?;
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'queued',
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         available_at_ms = ?1,
                         attempt_id = NULL,
                         submission_id = NULL,
                         error_summary = NULL,
                         updated_at_ms = ?1
                     WHERE receipt_id = ?2
                       AND kind = 'work'
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?3
                       AND goal_rev = ?4
                       AND auth_epoch = ?5
                       AND stop_epoch = ?6
                       AND assignment_id IS NULL
                       AND lease_until_ms > ?1",
                    params![
                        now_ms,
                        receipt_id.as_str(),
                        attempt_id.as_str(),
                        goal_rev_db,
                        auth_epoch_db,
                        stop_epoch_db,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected != 1 {
                return Err(StoreError::IntakeConflict {
                    reason: "release retry rejected: attempt expired, superseded, or revision mismatch"
                        .to_owned(),
                });
            }
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            Ok(())
        })
    }

    /// Only ordinary failed Work can be explicitly retried without an assignment decision.
    pub fn requeue_failed_work(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        attempt_id: &AttemptId,
    ) -> StoreResult<()> {
        self.with_short_write_tx(|tx|{
            lease.verify_in_tx(&tx.tx,self)?;
            let now=self.intake_now_ms(0);
            tx.ensure_queue_has_capacity()?;
            let affected=tx.tx.execute(
                "UPDATE unified_intake SET status='queued',updated_at_ms=?3,available_at_ms=?3,
                    attempt_id=NULL,submission_id=NULL,error_summary=NULL
                 WHERE kind='work' AND receipt_id=?1 AND status='failed' AND attempt_id=?2 AND assignment_id IS NULL
                   AND NOT EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id=?1 AND state IN ('intent','unknown','succeeded'))
                   AND NOT EXISTS(SELECT 1 FROM session_control_state c WHERE c.root_session_id=unified_intake.root_session_id
                      AND c.scope_key=unified_intake.scope_key AND (c.auth_epoch>unified_intake.auth_epoch OR c.stop_epoch>unified_intake.stop_epoch))",
                params![receipt_id.as_str(),attempt_id.as_str(),now])?;
            if affected!=1{return Err(StoreError::RouterTaskConflict);}
            bump_visible_revision_in_tx(&tx.tx,now)?;
            Ok(())
        })
    }

    /// Account for a known terminal observation before execution was claimed.
    pub fn reconcile_pending_work(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        status: IntakeStatus,
    ) -> StoreResult<()> {
        if !matches!(
            status,
            IntakeStatus::Completed
                | IntakeStatus::Failed
                | IntakeStatus::Cancelled
        ) {
            return Err(StoreError::RouterTaskConflict);
        }
        self.with_short_write_tx(|tx|{
            lease.verify_in_tx(&tx.tx,self)?;
            let now=self.intake_now_ms(0);
            let changed=tx.tx.execute("UPDATE unified_intake SET status=?2,updated_at_ms=?3
                WHERE receipt_id=?1 AND kind='work' AND status IN ('queued','prepared') AND attempts=0
                AND NOT EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id=?1 AND state IN ('intent','unknown'))",
                params![receipt_id.as_str(),status.as_db_str(),now])?;
            if changed!=1{return Err(StoreError::RouterTaskConflict);}
            bump_visible_revision_in_tx(&tx.tx,now)?;
            Ok(())
        })
    }

    /// Reconciles a crashed or expired `Claimed`/`Running` Work attempt whose
    /// exact `(receipt_id, attempt_id, session_id, submission_id)` is already
    /// proven terminal on disk, without relaxing the active-lease fence on
    /// [`Self::settle_intake`] or allowing an old receipt to settle a newer attempt.
    pub fn reconcile_committed_work_attempt(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        attempt_id: &AttemptId,
        session_id: &SessionId,
        submission_id: &str,
        terminal_status: IntakeStatus,
    ) -> StoreResult<bool> {
        if !matches!(
            terminal_status,
            IntakeStatus::Completed
                | IntakeStatus::Failed
                | IntakeStatus::Cancelled
        ) {
            return Err(StoreError::InvalidIdentifier {
                kind: "IntakeStatus",
                reason: "reconcile_committed_work_attempt requires completed, failed, or cancelled"
                    .to_owned(),
            });
        }
        validate_scope_text("submission_id", submission_id)?;
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(0);
            let row =
                query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "reconcile rejected: receipt not found"
                            .to_owned(),
                    }
                })?;
            if row.kind != super::IntakeKind::Work
                || row.attempt_id.as_ref() != Some(attempt_id)
                || row.session_id.as_ref() != Some(session_id)
                || row.submission_id.as_deref() != Some(submission_id)
            {
                return Err(StoreError::IntakeConflict {
                    reason:
                        "reconcile rejected: attempt, session, or submission mismatch"
                            .to_owned(),
                });
            }
            let unresolved_ops: i64 = tx
                .tx
                .query_row(
                    "SELECT COUNT(*) FROM external_op_intents
                     WHERE receipt_id = ?1 AND state IN ('intent', 'unknown')",
                    params![receipt_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(StoreError::from_sqlite)?;
            if unresolved_ops > 0 {
                return Err(StoreError::IntakeConflict {
                    reason: "cannot reconcile intake while unresolved external op exists"
                        .to_owned(),
                });
            }
            if row.status == terminal_status {
                return Ok(false);
            }
            if !matches!(
                row.status,
                IntakeStatus::Claimed | IntakeStatus::Running
            ) {
                return Err(StoreError::IntakeConflict {
                    reason: format!(
                        "reconcile rejected: receipt status '{}' cannot transition to '{}'",
                        row.status.as_db_str(),
                        terminal_status.as_db_str(),
                    ),
                });
            }
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;
            if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                return Err(StoreError::IntakeConflict {
                    reason: "reconcile rejected: scope stopped or auth revoked"
                        .to_owned(),
                });
            }
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = ?1,
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         updated_at_ms = ?2
                     WHERE receipt_id = ?3
                       AND kind = 'work'
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?4
                       AND session_id = ?5
                       AND submission_id = ?6",
                    params![
                        terminal_status.as_db_str(),
                        now_ms,
                        receipt_id.as_str(),
                        attempt_id.as_str(),
                        session_id.as_str(),
                        submission_id,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected != 1 {
                return Err(StoreError::IntakeConflict {
                    reason: "reconcile rejected: attempt state raced"
                        .to_owned(),
                });
            }
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            Ok(true)
        })
    }

    /// Explicit user cancellation. Callbacks instead need the exact attempt fence.
    pub fn cancel_work_intakes(
        &self,
        lease: &HostExecutionLease,
        receipts: &[ReceiptId],
    ) -> StoreResult<()> {
        self.with_short_write_tx(|tx|{
            lease.verify_in_tx(&tx.tx,self)?;
            let now=self.intake_now_ms(0);
            let mut changed=false;
            for id in receipts {
                let row=query_intake_by_id(&tx.tx,id)?.ok_or(StoreError::RouterTaskNotFound)?;
                if row.kind!=super::IntakeKind::Work{return Err(StoreError::RouterTaskConflict);}
                if row.status.is_terminal(){continue;}
                super::cancel_receipt(&tx.tx,id.as_str(),now)?;
                if let Some(aid)=row.assignment_id{
                    tx.tx.execute("UPDATE task_assignments SET phase='cancelled',ready=0,
                        outcome=CASE WHEN attempt_id IS NULL THEN NULL WHEN EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id=?2 AND state IN ('unknown','intent')) THEN 'uncertain' ELSE 'cancelled' END,row_rev=row_rev+1
                        WHERE assignment_id=?1 AND receipt_id=?2 AND phase='bound'",params![aid.as_str(),id.as_str()])?;
                }
                changed=true;
            }
            if changed{bump_visible_revision_in_tx(&tx.tx,now)?;}
            Ok(())
        })
    }

    /// Binds `(session_id, submission_id)` onto a claimed attempt and transitions
    /// it to `Running`, fenced by active lease and current control epochs.
    pub fn bind_intake_execution(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        attempt_id: &AttemptId,
        session_id: &SessionId,
        submission_id: &str,
        now_ms: i64,
    ) -> StoreResult<IntakeRecord> {
        validate_scope_text("submission_id", submission_id)?;
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(now_ms);

            let _active = verify_active_attempt_in_tx(
                &tx.tx, receipt_id, attempt_id, None, now_ms, "bind",
            )?;
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'running',
                         session_id = ?1,
                         submission_id = ?2,
                         updated_at_ms = ?3
                     WHERE receipt_id = ?4
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?5
                       AND lease_until_ms > ?3
                       AND (assignment_id IS NULL OR (session_id=?1 AND submission_id=?2))",
                    params![
                        session_id.as_str(),
                        submission_id,
                        now_ms,
                        receipt_id.as_str(),
                        attempt_id.as_str(),
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Err(StoreError::IntakeConflict {
                    reason: "bind rejected: attempt stale, expired, or settled"
                        .to_owned(),
                });
            }
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "bound receipt missing".to_owned(),
                }
            })
        })
    }

    /// Renews an active attempt lease iff `(attempt_id, goal_rev, auth_epoch, stop_epoch)`
    /// all match and the lease has not expired or been stopped/revoked.
    ///
    /// Intentionally does not advance `visible_revision` because lease renewal is a
    /// liveness heartbeat (`lease_until_ms` / `updated_at_ms` only) with no
    /// projection-visible status, slot, delivery, or external-op transition.
    pub fn renew_intake_lease(
        &self,
        lease: &HostExecutionLease,
        req: &IntakeLeaseRenewRequest,
    ) -> StoreResult<IntakeRecord> {
        let goal_rev_db = i64::try_from(req.goal_rev).unwrap_or(i64::MAX);
        let auth_epoch_db = i64::try_from(req.auth_epoch).unwrap_or(i64::MAX);
        let stop_epoch_db = i64::try_from(req.stop_epoch).unwrap_or(i64::MAX);

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(req.now_ms);
            if req.lease_until_ms <= now_ms {
                return Err(StoreError::InvalidIdentifier {
                    kind: "lease_until_ms",
                    reason: "renewed lease_until_ms must exceed now_ms".to_owned(),
                });
            }

            let _active = verify_active_attempt_in_tx(
                &tx.tx,
                &req.receipt_id,
                &req.attempt_id,
                Some(ExpectedAttemptRevision {
                    goal_rev: req.goal_rev,
                    auth_epoch: req.auth_epoch,
                    stop_epoch: req.stop_epoch,
                }),
                now_ms,
                "lease renew",
            )?;
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET lease_until_ms = ?1, updated_at_ms = ?2
                     WHERE receipt_id = ?3
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?4
                       AND goal_rev = ?5
                       AND auth_epoch = ?6
                       AND stop_epoch = ?7
                       AND lease_until_ms > ?2",
                    params![
                        req.lease_until_ms,
                        now_ms,
                        req.receipt_id.as_str(),
                        req.attempt_id.as_str(),
                        goal_rev_db,
                        auth_epoch_db,
                        stop_epoch_db,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Err(StoreError::IntakeConflict {
                    reason: "lease renew rejected: expired, superseded, or revision mismatch"
                        .to_owned(),
                });
            }
            query_intake_by_id(&tx.tx, &req.receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "renewed receipt missing".to_owned(),
                }
            })
        })
    }

    /// Reclaims an expired `Claimed`/`Running` lease safely:
    /// - If unresolved external ops (`intent`/`unknown`) exist, transitions to
    ///   `NeedsVerification` (never blindly requeues).
    /// - If the scope was stopped or auth revoked, transitions to `Cancelled`.
    /// - Otherwise requeues when under `max_attempts`, or marks `Dead`.
    pub fn reclaim_expired_lease(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        requeue_available_at_ms: Option<i64>,
        max_attempts: u32,
        now_ms: i64,
    ) -> StoreResult<IntakeRecord> {
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(now_ms);

            let row =
                query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "receipt not found for lease reclaim"
                            .to_owned(),
                    }
                })?;
            if !matches!(
                row.status,
                IntakeStatus::Claimed | IntakeStatus::Running
            ) {
                return Err(StoreError::IntakeConflict {
                    reason: "receipt is not claimed or running".to_owned(),
                });
            }
            if row.lease_until_ms.is_some_and(|until| until > now_ms) {
                return Err(StoreError::IntakeConflict {
                    reason: "lease has not expired yet".to_owned(),
                });
            }

            let has_unresolved_ops = promote_in_flight_external_ops_to_unknown(
                &tx.tx, receipt_id, now_ms,
            )?;
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;

            let (next_status, next_avail, err_note) = if has_unresolved_ops {
                (
                    IntakeStatus::NeedsVerification,
                    row.available_at_ms,
                    Some("unresolved_external_op_after_lease_expiry"),
                )
            } else if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                (
                    IntakeStatus::Cancelled,
                    row.available_at_ms,
                    Some("expired_attempt_invalidated_by_scope"),
                )
            } else if let Some(avail) = requeue_available_at_ms
                && row.attempts < max_attempts
            {
                (IntakeStatus::Queued, avail, None)
            } else {
                (
                    IntakeStatus::Dead,
                    row.available_at_ms,
                    Some("max_attempts_exhausted"),
                )
            };

            tx.tx
                .execute(
                    "UPDATE unified_intake
                     SET status = ?1,
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         available_at_ms = ?2,
                         error_summary = COALESCE(?3, error_summary),
                         updated_at_ms = ?4
                     WHERE receipt_id = ?5 AND status IN ('claimed', 'running')",
                    params![
                        next_status.as_db_str(),
                        next_avail,
                        err_note,
                        now_ms,
                        receipt_id.as_str(),
                    ],
                )
                .map_err(StoreError::from_sqlite)?;

            if next_status==IntakeStatus::Queued{clear_retry(&tx.tx,&row)?;}
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "reclaimed receipt missing".to_owned(),
                }
            })
        })
    }

    /// Reclaims one confirmed-orphaned `Claimed`/`Running` Work attempt under
    /// exclusive host execution authority (`HostExecutionLease`), fenced by an
    /// exact `expected_attempt_id` CAS check.
    ///
    /// Unlike [`Self::reclaim_expired_lease`], this permits reclaiming an
    /// unexpired predecessor lease after crash takeover, returns `Ok(None)`
    /// without mutating storage if the row already settled or belongs to a
    /// different `attempt_id`, and never auto-requeues non-legacy Work or
    /// mutates `task_assignments`:
    /// - If unresolved `external_op_intents` (`intent`/`unknown`) exist or
    ///   `force_needs_verification` is set, promotes `intent -> unknown`
    ///   preserving existing `reconciliation_evidence` and transitions to
    ///   `NeedsVerification`.
    /// - Else if the scope was stopped or auth-revoked (`stop_epoch`/`auth_epoch`),
    ///   transitions to `Cancelled`.
    /// - Else for legacy `LEGACY_SCOPE` rows only, requeues when
    ///   `requeue_legacy_at_ms` is `Some(avail)`, queue capacity allows, and no
    ///   `succeeded` external op exists; otherwise transitions to `Failed`.
    /// - For all non-legacy Work rows (including assignments), transitions to
    ///   `Failed` while preserving `attempt_id`, `submission_id`, existing
    ///   `error_summary`, and `task_assignments`.
    pub fn reclaim_orphaned_work_attempt(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        expected_attempt_id: &AttemptId,
        force_needs_verification: bool,
        requeue_legacy_at_ms: Option<i64>,
        now_ms: i64,
    ) -> StoreResult<Option<IntakeRecord>> {
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(now_ms);

            let Some(row) = query_intake_by_id(&tx.tx, receipt_id)? else {
                return Ok(None);
            };
            if row.kind != super::IntakeKind::Work
                || !matches!(
                    row.status,
                    IntakeStatus::Claimed | IntakeStatus::Running
                )
                || row.attempt_id.as_ref() != Some(expected_attempt_id)
            {
                return Ok(None);
            }

            let has_unresolved_ops = promote_in_flight_external_ops_to_unknown(
                &tx.tx, receipt_id, now_ms,
            )?;
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;

            let (next_status, next_avail, err_note) = if has_unresolved_ops
                || force_needs_verification
            {
                (
                    IntakeStatus::NeedsVerification,
                    row.available_at_ms,
                    Some("unresolved_external_op_after_lease_expiry"),
                )
            } else if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                (
                    IntakeStatus::Cancelled,
                    row.available_at_ms,
                    Some("expired_attempt_invalidated_by_scope"),
                )
            } else if row.is_legacy_work_scope()
                && row.assignment_id.is_none()
                && let Some(avail) = requeue_legacy_at_ms
            {
                let has_succeeded_op: bool = tx
                    .tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id = ?1 AND state = 'succeeded')",
                        params![receipt_id.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from_sqlite)?;
                let has_capacity = match tx.ensure_queue_has_capacity() {
                    Ok(()) => true,
                    Err(StoreError::QueueFull { .. }) => false,
                    Err(err) => return Err(err),
                };
                if !has_succeeded_op && has_capacity {
                    (IntakeStatus::Queued, avail, None)
                } else {
                    (
                        IntakeStatus::Failed,
                        row.available_at_ms,
                        Some("orphaned_running_attempt_reconciled"),
                    )
                }
            } else {
                (
                    IntakeStatus::Failed,
                    row.available_at_ms,
                    Some("orphaned_running_attempt_reconciled"),
                )
            };

            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = ?1,
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         available_at_ms = ?2,
                         error_summary = COALESCE(error_summary, ?3),
                         updated_at_ms = ?4
                     WHERE receipt_id = ?5
                       AND kind = 'work'
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?6",
                    params![
                        next_status.as_db_str(),
                        next_avail,
                        err_note,
                        now_ms,
                        receipt_id.as_str(),
                        expected_attempt_id.as_str(),
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Ok(None);
            }

            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            let updated =
                query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "reclaimed orphaned work receipt missing"
                            .to_owned(),
                    }
                })?;
            Ok(Some(updated))
        })
    }

    /// Conditionally settles an active attempt into a terminal state, optionally
    /// recording an idempotent `downstream_followups` entry in the same short tx.
    ///
    /// Rejects stale/late attempts whose `attempt_id`, `goal_rev`, `auth_epoch`,
    /// or `stop_epoch` no longer match or whose row was already stopped/settled.
    pub fn settle_intake(
        &self,
        lease: &HostExecutionLease,
        req: &IntakeSettleRequest,
    ) -> StoreResult<IntakeRecord> {
        if !req.terminal_status.is_terminal() {
            return Err(StoreError::InvalidIdentifier {
                kind: "IntakeStatus",
                reason: "settle_intake requires a terminal status".to_owned(),
            });
        }
        let goal_rev_db = i64::try_from(req.goal_rev).unwrap_or(i64::MAX);
        let auth_epoch_db = i64::try_from(req.auth_epoch).unwrap_or(i64::MAX);
        let stop_epoch_db = i64::try_from(req.stop_epoch).unwrap_or(i64::MAX);
        let delivery_sha_hex =
            req.delivery_sha256.as_ref().map(ContentDigest::to_hex);

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(req.now_ms);

            let _active = verify_active_attempt_in_tx(
                &tx.tx,
                &req.receipt_id,
                &req.attempt_id,
                Some(ExpectedAttemptRevision {
                    goal_rev: req.goal_rev,
                    auth_epoch: req.auth_epoch,
                    stop_epoch: req.stop_epoch,
                }),
                now_ms,
                "settle",
            )?;
            if req.terminal_status == IntakeStatus::NeedsVerification{
                tx.tx.execute("UPDATE external_op_intents SET state='unknown',updated_at_ms=?2 WHERE receipt_id=?1 AND state='intent'",params![req.receipt_id.as_str(),now_ms])?;
            } else {
                let unresolved_ops: i64 = tx
                    .tx
                    .query_row(
                        "SELECT COUNT(*) FROM external_op_intents
                         WHERE receipt_id = ?1 AND state IN ('intent', 'unknown')",
                        params![req.receipt_id.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from_sqlite)?;
                if unresolved_ops > 0 {
                    return Err(StoreError::IntakeConflict {
                        reason: "cannot settle intake while unresolved external op exists"
                            .to_owned(),
                    });
                }
            }

            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = ?1,
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         delivery_path = COALESCE(?2, delivery_path),
                         delivery_sha256 = COALESCE(?3, delivery_sha256),
                         error_summary = COALESCE(?4, error_summary),
                         updated_at_ms = ?5
                     WHERE receipt_id = ?6
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?7
                       AND goal_rev = ?8
                       AND auth_epoch = ?9
                       AND stop_epoch = ?10
                       AND lease_until_ms > ?5",
                    params![
                        req.terminal_status.as_db_str(),
                        req.delivery_path.as_deref(),
                        delivery_sha_hex.as_deref(),
                        req.error_summary.as_deref(),
                        now_ms,
                        req.receipt_id.as_str(),
                        req.attempt_id.as_str(),
                        goal_rev_db,
                        auth_epoch_db,
                        stop_epoch_db,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Err(StoreError::IntakeConflict {
                    reason:
                        "settle rejected: attempt expired, superseded, or revision mismatch"
                            .to_owned(),
                });
            }

            if let Some(followup_key) = &req.followup_key {
                validate_scope_text("followup_key", followup_key)?;
                tx.tx
                    .execute(
                        "INSERT OR IGNORE INTO downstream_followups (
                            followup_key, receipt_id, consumed_at_ms
                         ) VALUES (?1, ?2, ?3)",
                        params![
                            followup_key,
                            req.receipt_id.as_str(),
                            now_ms
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }

            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_intake_by_id(&tx.tx, &req.receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "settled receipt missing".to_owned(),
                }
            })
        })
    }

    /// Returns `true` when `followup_key` has already been recorded in `downstream_followups`.
    pub fn is_followup_consumed(
        &self,
        followup_key: &str,
    ) -> StoreResult<bool> {
        let conn = self.lock_conn()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM downstream_followups WHERE followup_key = ?1",
                params![followup_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(found.is_some())
    }
}

fn promote_in_flight_external_ops_to_unknown(
    tx: &rusqlite::Transaction<'_>,
    receipt_id: &ReceiptId,
    now_ms: i64,
) -> StoreResult<bool> {
    let unresolved_ops: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM external_op_intents
             WHERE receipt_id = ?1 AND state IN ('intent', 'unknown')",
            params![receipt_id.as_str()],
            |r| r.get(0),
        )
        .map_err(StoreError::from_sqlite)?;
    if unresolved_ops > 0 {
        tx.execute(
            "UPDATE external_op_intents
             SET state = 'unknown',
                 reconciliation_evidence = COALESCE(reconciliation_evidence, 'lease_expired_in_flight'),
                 updated_at_ms = ?1
             WHERE receipt_id = ?2 AND state = 'intent'",
            params![now_ms, receipt_id.as_str()],
        )
        .map_err(StoreError::from_sqlite)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn clear_retry(
    conn: &rusqlite::Connection,
    row: &IntakeRecord,
) -> StoreResult<()> {
    if let Some(aid) = &row.assignment_id {
        let changed=conn.execute("UPDATE task_assignments SET attempt_id=NULL,submission_id=NULL,row_rev=row_rev+1
            WHERE assignment_id=?1 AND receipt_id=?2 AND attempt_id=?3 AND phase='bound' AND outcome IS NULL",
            params![aid.as_str(),row.receipt_id.as_str(),row.attempt_id.as_ref().map(AttemptId::as_str)])?;
        if changed != 1 {
            return Err(StoreError::RouterTaskConflict);
        }
    }
    Ok(())
}

#[cfg(test)]
mod orphan_reclaim_tests {
    use super::*;
    use crate::{
        AssignmentDraft, AssignmentPhase, BootId, ContentDigest,
        DEFAULT_MAX_QUEUED_WORK, ExternalOpIntentDraft,
        ExternalOpSettleRequest, ExternalOpState, HostImmutableConfig,
        IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft, IntakeKind,
        IntakeSettleRequest, OperationKey, RouterTaskDraft, RouterTaskScope,
        TaskId, WorkQueueItem, WorkQueueStatus, WorkSlotId,
    };

    fn test_store(now: i64) -> (RuntimeStore, HostExecutionLease) {
        let store = RuntimeStore::open_in_memory(
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open in-memory store")
        .with_intake_clock(move || now);
        let (lease, _) = store
            .acquire_execution_authority()
            .expect("acquire execution lease");
        (store, lease)
    }

    fn accept_work(
        store: &RuntimeStore,
        lease: &HostExecutionLease,
        id: &str,
        session: &str,
        now: i64,
    ) -> ReceiptId {
        let rid = ReceiptId::new(id).expect("rid");
        store
            .accept_intake(
                lease,
                &IntakeDraft {
                    receipt_id: rid.clone(),
                    kind: IntakeKind::Work,
                    root_session_id: "root-1".to_owned(),
                    scope_key: "home".to_owned(),
                    request_key: id.to_owned(),
                    payload_body: "{}".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: Some(SessionId::new(session).expect("sid")),
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: now,
                    now_ms: now,
                },
            )
            .expect("accept work");
        rid
    }

    #[test]
    fn reclaim_orphaned_work_attempt_handles_non_legacy_effects_stopped_assignment_and_terminal()
     {
        let now = 10_000_i64;
        let (store, lease) = test_store(now);

        // 1. Non-legacy `Claimed` ordinary work with unexpired lease on slot 0.
        let r_claimed = accept_work(&store, &lease, "nl-claimed", "w-0", now);
        let IntakeClaimOutcome::Claimed(c0) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r_claimed.clone(),
                    submission_id: Some("sub-0".to_owned()),
                    slot: Some(WorkSlotId::new(0).expect("slot 0")),
                    session_id: Some(SessionId::new("w-0").expect("w-0")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim slot 0")
        else {
            panic!("expected slot 0 claim");
        };
        let att0 = c0.attempt_id.clone().expect("att0");
        {
            let conn = store.lock_conn().expect("lock");
            conn.execute(
                "UPDATE unified_intake SET error_summary = 'prior-failure-evidence' WHERE receipt_id = ?1",
                params![r_claimed.as_str()],
            )
            .expect("seed prior error_summary");
        }

        // Legacy ShortWriteTx::update_work_status must stay strictly isolated to LEGACY_SCOPE.
        let legacy_touched = store
            .with_short_write_tx(|tx| {
                tx.update_work_status(
                    &TaskId::new("nl-claimed").expect("tid"),
                    WorkQueueStatus::Failed,
                    now + 1,
                )
            })
            .expect("legacy update check");
        assert!(
            !legacy_touched,
            "legacy ShortWriteTx::update_work_status must never be relaxed for non-legacy scope"
        );

        // 2. Non-legacy `Running` work on slot 1 with both an `intent` op and an `unknown` op
        //    carrying prior reconciliation evidence (must never be cleared!).
        let r_ops = accept_work(&store, &lease, "nl-ops", "w-1", now);
        let IntakeClaimOutcome::Claimed(c1) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r_ops.clone(),
                    submission_id: Some("sub-1".to_owned()),
                    slot: Some(WorkSlotId::new(1).expect("slot 1")),
                    session_id: Some(SessionId::new("w-1").expect("w-1")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim slot 1")
        else {
            panic!("expected slot 1 claim");
        };
        let att1 = c1.attempt_id.clone().expect("att1");
        store
            .bind_intake_execution(
                &lease,
                &r_ops,
                &att1,
                &SessionId::new("w-1").expect("w-1"),
                "sub-1",
                now,
            )
            .expect("bind slot 1");
        let op_intent = OperationKey::new("op-intent-1").expect("op1");
        store
            .record_external_op_intent(
                &lease,
                &ExternalOpIntentDraft {
                    op_key: op_intent.clone(),
                    receipt_id: r_ops.clone(),
                    assignment_id: None,
                    attempt_id: att1.clone(),
                    action_kind: "send_mail".to_owned(),
                    target_summary: "alice@example.com".to_owned(),
                    args_digest: ContentDigest::from_bytes(b"mail-1"),
                    now_ms: now,
                },
            )
            .expect("record intent op");
        let op_unknown = OperationKey::new("op-unknown-1").expect("op2");
        store
            .record_external_op_intent(
                &lease,
                &ExternalOpIntentDraft {
                    op_key: op_unknown.clone(),
                    receipt_id: r_ops.clone(),
                    assignment_id: None,
                    attempt_id: att1.clone(),
                    action_kind: "create_ticket".to_owned(),
                    target_summary: "proj/1".to_owned(),
                    args_digest: ContentDigest::from_bytes(b"ticket-1"),
                    now_ms: now,
                },
            )
            .expect("record second op");
        store
            .settle_external_op(
                &lease,
                &ExternalOpSettleRequest {
                    op_key: op_unknown.clone(),
                    receipt_id: r_ops.clone(),
                    attempt_id: att1.clone(),
                    state: ExternalOpState::Unknown,
                    remote_id: None,
                    reconciliation_evidence: Some(
                        "provider-timeout-proof".to_owned(),
                    ),
                    reconciliation_proof: None,
                    now_ms: now,
                },
            )
            .expect("settle second op unknown");

        // 3. Non-legacy Assignment `Claimed` on slot 2 with unexpired lease.
        let scope = RouterTaskScope {
            root_session_id: "root-1".to_owned(),
            scope_key: "home".to_owned(),
        };
        let jobs = store
            .save_router_tasks(
                &scope,
                "origin-1",
                None,
                &[RouterTaskDraft {
                    item_key: "job-1".to_owned(),
                    title: "Job 1".to_owned(),
                    acceptance: "Done".to_owned(),
                    depends_on: Vec::new(),
                }],
            )
            .expect("save router task");
        let prepared = store
            .prepare_assignments(
                &scope,
                &jobs[0].task_id,
                jobs[0].goal_rev,
                &[AssignmentDraft {
                    slot_key: "main".to_owned(),
                    required: true,
                    operation_key: "assign-op-1".to_owned(),
                    grant_id: "origin-1".to_owned(),
                    origin_id: "origin-1".to_owned(),
                    fingerprint: ContentDigest::from_bytes(b"assign-1"),
                }],
            )
            .expect("prepare assignment");
        let reserved = store
            .reserve_assignment(&scope, &prepared[0], "w-2", 1)
            .expect("reserve assignment");
        let r_assign = ReceiptId::new("assignment-accepted-1").expect("rid");
        let bound = store
            .bind_assignment(
                &scope,
                &reserved,
                &WorkQueueItem {
                    task_id: TaskId::new(r_assign.as_str()).expect("tid"),
                    session_id: SessionId::new("w-2").expect("w-2"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: now,
                    updated_at_ms: now,
                },
                None,
                "[]",
            )
            .expect("bind assignment");
        let published = store
            .publish_assignment(&scope, &bound)
            .expect("publish assignment");
        let IntakeClaimOutcome::Claimed(c2) = store
            .claim_work_assignment(
                &lease,
                &scope,
                &published,
                &IntakeClaimRequest {
                    receipt_id: r_assign.clone(),
                    submission_id: Some("sub-assign-2".to_owned()),
                    slot: Some(WorkSlotId::new(2).expect("slot 2")),
                    session_id: Some(SessionId::new("w-2").expect("w-2")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim assignment slot 2")
        else {
            panic!("expected assignment claim");
        };
        let att2 = c2.attempt_id.clone().expect("att2");
        let assign_before = store
            .assignment(&scope, &published.assignment_id)
            .expect("assignment before");
        assert_eq!(assign_before.phase, AssignmentPhase::Bound);
        assert_eq!(assign_before.attempt_id.as_deref(), Some(att2.as_str()));
        assert_eq!(assign_before.outcome, None);

        // 4. Terminal `Completed` work (freed slot 3) + stale `stop_epoch` running row on slot 3.
        let r_done = accept_work(&store, &lease, "nl-done", "w-done", now);
        let IntakeClaimOutcome::Claimed(c_done) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r_done.clone(),
                    submission_id: Some("sub-done".to_owned()),
                    slot: Some(WorkSlotId::new(3).expect("slot 3")),
                    session_id: Some(SessionId::new("w-done").expect("w-done")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim done")
        else {
            panic!("expected done claim");
        };
        let att_done = c_done.attempt_id.clone().expect("att_done");
        store
            .settle_intake(
                &lease,
                &IntakeSettleRequest {
                    receipt_id: r_done.clone(),
                    attempt_id: att_done.clone(),
                    goal_rev: c_done.goal_rev,
                    auth_epoch: c_done.auth_epoch,
                    stop_epoch: c_done.stop_epoch,
                    terminal_status: IntakeStatus::Completed,
                    delivery_path: None,
                    delivery_sha256: None,
                    error_summary: None,
                    followup_key: None,
                    now_ms: now,
                },
            )
            .expect("settle done");

        let r_stopped = ReceiptId::new("nl-stopped").expect("rid");
        store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: r_stopped.clone(),
                    kind: IntakeKind::Work,
                    root_session_id: "root-stopped".to_owned(),
                    scope_key: "home".to_owned(),
                    request_key: "nl-stopped".to_owned(),
                    payload_body: "{}".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: Some(SessionId::new("w-3").expect("w-3")),
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: now,
                    now_ms: now,
                },
            )
            .expect("accept stopped");
        let IntakeClaimOutcome::Claimed(c3) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r_stopped.clone(),
                    submission_id: Some("sub-3".to_owned()),
                    slot: Some(WorkSlotId::new(3).expect("slot 3")),
                    session_id: Some(SessionId::new("w-3").expect("w-3")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim slot 3")
        else {
            panic!("expected slot 3 claim");
        };
        let att3 = c3.attempt_id.clone().expect("att3");
        {
            let conn = store.lock_conn().expect("lock");
            conn.execute(
                "INSERT INTO session_control_state (
                    root_session_id, scope_key, stop_epoch, auth_epoch,
                    last_stop_at_ms, updated_at_ms
                 ) VALUES ('root-stopped', 'home', 2, 1, ?1, ?1)",
                params![now],
            )
            .expect("bump stop_epoch");
        }

        // Mismatched attempt_id and already-terminal rows MUST return Ok(None) with zero mutation.
        let rev_before_noop = store.visible_revision().expect("rev");
        assert!(
            store
                .reclaim_orphaned_work_attempt(
                    &lease,
                    &r_claimed,
                    &AttemptId::generate(),
                    false,
                    Some(now + 1),
                    now + 1,
                )
                .expect("mismatched attempt")
                .is_none()
        );
        assert!(
            store
                .reclaim_orphaned_work_attempt(
                    &lease,
                    &r_done,
                    &att_done,
                    false,
                    Some(now + 1),
                    now + 1,
                )
                .expect("terminal row")
                .is_none()
        );
        assert_eq!(store.visible_revision().expect("rev"), rev_before_noop);
        assert_eq!(
            store.get_intake(&r_done).expect("done").unwrap().status,
            IntakeStatus::Completed
        );

        // Reclaim all 4 orphaned slots even though leases are unexpired!
        // Passing `requeue_legacy_at_ms = Some(...)` must STILL never auto-requeue non-legacy rows.
        let rec0 = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &r_claimed,
                &att0,
                false,
                Some(now + 5),
                now + 5,
            )
            .expect("reclaim slot 0")
            .expect("reclaimed 0");
        assert_eq!(rec0.status, IntakeStatus::Failed);
        assert_eq!(rec0.assigned_slot, None);
        assert_eq!(rec0.lease_until_ms, None);
        assert_eq!(rec0.attempt_id, Some(att0));
        assert_eq!(
            rec0.error_summary.as_deref(),
            Some("prior-failure-evidence"),
            "existing failure evidence in error_summary must never be overwritten"
        );

        let rec1 = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &r_ops,
                &att1,
                false,
                Some(now + 5),
                now + 5,
            )
            .expect("reclaim slot 1")
            .expect("reclaimed 1");
        assert_eq!(rec1.status, IntakeStatus::NeedsVerification);
        assert_eq!(rec1.assigned_slot, None);
        assert_eq!(rec1.lease_until_ms, None);
        let op1_after =
            store.get_external_op(&op_intent).expect("op1").unwrap();
        assert_eq!(op1_after.state, ExternalOpState::Unknown);
        assert_eq!(
            op1_after.reconciliation_evidence.as_deref(),
            Some("lease_expired_in_flight")
        );
        let op2_after =
            store.get_external_op(&op_unknown).expect("op2").unwrap();
        assert_eq!(op2_after.state, ExternalOpState::Unknown);
        assert_eq!(
            op2_after.reconciliation_evidence.as_deref(),
            Some("provider-timeout-proof"),
            "existing reconciliation risk evidence must never be cleared"
        );

        let rec2 = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &r_assign,
                &att2,
                false,
                Some(now + 5),
                now + 5,
            )
            .expect("reclaim slot 2")
            .expect("reclaimed 2");
        assert_eq!(rec2.status, IntakeStatus::Failed);
        assert_eq!(rec2.assigned_slot, None);
        assert_eq!(rec2.lease_until_ms, None);
        assert_eq!(rec2.attempt_id, Some(att2));
        assert_eq!(rec2.submission_id.as_deref(), Some("sub-assign-2"));
        let assign_after = store
            .assignment(&scope, &published.assignment_id)
            .expect("assignment after");
        assert_eq!(
            assign_after, assign_before,
            "orphan slot release must never mutate or clear task_assignments"
        );
        assert!(
            !store
                .assignment_eligible(&scope, &assign_after)
                .expect("eligible"),
            "crashed assignment must never become auto-claimable"
        );

        let rec3 = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &r_stopped,
                &att3,
                false,
                Some(now + 5),
                now + 5,
            )
            .expect("reclaim slot 3")
            .expect("reclaimed 3");
        assert_eq!(rec3.status, IntakeStatus::Cancelled);
        assert_eq!(rec3.assigned_slot, None);
        assert_eq!(rec3.lease_until_ms, None);

        // All 4 slots (0..4) must now be immediately claimable by fresh non-legacy Work!
        for slot_idx in 0_u8..4 {
            let fresh_id = accept_work(
                &store,
                &lease,
                &format!("fresh-slot-{slot_idx}"),
                &format!("w-fresh-{slot_idx}"),
                now + 10,
            );
            let outcome = store
                .claim_intake(
                    &lease,
                    &IntakeClaimRequest {
                        receipt_id: fresh_id,
                        submission_id: Some(format!("sub-fresh-{slot_idx}")),
                        slot: Some(WorkSlotId::new(slot_idx).expect("slot")),
                        session_id: Some(
                            SessionId::new(format!("w-fresh-{slot_idx}"))
                                .expect("sid"),
                        ),
                        lease_until_ms: now + 70_000,
                        now_ms: now + 10,
                    },
                )
                .expect("claim fresh slot");
            assert!(
                matches!(outcome, IntakeClaimOutcome::Claimed(_)),
                "slot {slot_idx} must be reusable after orphan reclaim, got {outcome:?}"
            );
        }
    }

    #[test]
    fn reclaim_orphaned_work_attempt_enforces_host_lease_and_legacy_queue_cap()
    {
        let now = 20_000_i64;
        let (store, lease) = test_store(now);

        // Seed one legacy running item on slot 0 and verify QueueFull fallback to Failed.
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&WorkQueueItem {
                    task_id: TaskId::new("legacy-run-1").expect("tid"),
                    session_id: SessionId::new("s-leg").expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: now,
                    updated_at_ms: now,
                })?;
                assert!(
                    tx.claim_next_queued_work(
                        WorkSlotId::new(0).expect("slot 0"),
                        now,
                    )?
                    .is_some()
                );
                for idx in 0..DEFAULT_MAX_QUEUED_WORK {
                    tx.enqueue_work(&WorkQueueItem {
                        task_id: TaskId::new(format!("legacy-q-{idx}"))
                            .expect("tid"),
                        session_id: SessionId::new("s-leg").expect("sid"),
                        task_scope_id: None,
                        status: WorkQueueStatus::Queued,
                        priority: 0,
                        assigned_slot: None,
                        payload_json: "{}".to_owned(),
                        created_at_ms: now + i64::try_from(idx).unwrap_or(0),
                        updated_at_ms: now + i64::try_from(idx).unwrap_or(0),
                    })?;
                }
                Ok(())
            })
            .expect("seed full legacy queue");
        let legacy_rid = ReceiptId::new("legacy-run-1").expect("rid");
        let legacy_att = store
            .get_intake(&legacy_rid)
            .expect("get legacy")
            .unwrap()
            .attempt_id
            .expect("legacy att");

        // At 16/16 capacity, legacy requeue falls back to Failed without poisoning slot 0.
        let rec = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &legacy_rid,
                &legacy_att,
                false,
                Some(now + 1),
                now + 1,
            )
            .expect("reclaim legacy at QueueFull")
            .expect("reclaimed");
        assert_eq!(rec.status, IntakeStatus::Failed);
        assert_eq!(rec.assigned_slot, None);
        assert_eq!(
            store.pending_work_count().expect("pending"),
            DEFAULT_MAX_QUEUED_WORK
        );

        // Seed one non-legacy running row, then supersede host_execution_leases ->
        // reclaim_orphaned_work_attempt MUST fail closed with ExecutionAuthorityRequired.
        let r_host = ReceiptId::new("nl-other-host").expect("rid");
        store
            .with_short_write_tx(|tx| {
                let _ = tx.update_work_status(
                    &TaskId::new("legacy-q-0").expect("tid"),
                    WorkQueueStatus::Completed,
                    now + 2,
                )?;
                Ok(())
            })
            .expect("free one queue slot");
        let _ = accept_work(&store, &lease, r_host.as_str(), "w-host", now + 2);
        let IntakeClaimOutcome::Claimed(ch) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r_host.clone(),
                    submission_id: Some("sub-host".to_owned()),
                    slot: Some(WorkSlotId::new(0).expect("slot 0")),
                    session_id: Some(SessionId::new("w-host").expect("sid")),
                    lease_until_ms: now + 60_000,
                    now_ms: now + 2,
                },
            )
            .expect("claim host row")
        else {
            panic!("expected host claim");
        };
        let host_att = ch.attempt_id.clone().expect("host att");
        {
            let conn = store.lock_conn().expect("lock");
            conn.execute(
                "UPDATE host_execution_leases SET host_epoch = host_epoch + 1 WHERE lease_slot = 1",
                [],
            )
            .expect("supersede host epoch");
        }
        let rev_before = store.visible_revision().expect("rev");
        let err = store
            .reclaim_orphaned_work_attempt(
                &lease,
                &r_host,
                &host_att,
                false,
                None,
                now + 5,
            )
            .expect_err("superseded host lease must be rejected");
        assert!(
            matches!(err, StoreError::ExecutionAuthorityRequired { .. }),
            "expected ExecutionAuthorityRequired, got {err:?}"
        );
        assert_eq!(store.visible_revision().expect("rev"), rev_before);
        assert_eq!(
            store.get_intake(&r_host).expect("get").unwrap().status,
            IntakeStatus::Claimed
        );
    }

    #[test]
    fn release_work_for_retry_enforces_fences_and_external_op_guards() {
        let now = 30_000_i64;
        let (store, lease) = test_store(now);

        let rid = accept_work(&store, &lease, "retry-work-1", "w-retry", now);
        let IntakeClaimOutcome::Claimed(first) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: rid.clone(),
                    submission_id: Some("sub-retry-1".to_owned()),
                    slot: Some(WorkSlotId::new(0).expect("slot 0")),
                    session_id: Some(SessionId::new("w-retry").expect("sid")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("first claim")
        else {
            panic!("expected first claim");
        };
        let first_attempt = first.attempt_id.clone().expect("first attempt");
        store
            .bind_intake_execution(
                &lease,
                &rid,
                &first_attempt,
                &SessionId::new("w-retry").expect("sid"),
                "sub-retry-1",
                now,
            )
            .expect("bind first attempt");

        // Stale attempt_id or goal_rev must fail closed without mutating the running row.
        assert!(matches!(
            store.release_work_for_retry(
                &lease,
                &rid,
                &AttemptId::generate(),
                first.goal_rev,
                first.auth_epoch,
                first.stop_epoch,
            ),
            Err(StoreError::IntakeConflict { .. })
        ));
        assert!(matches!(
            store.release_work_for_retry(
                &lease,
                &rid,
                &first_attempt,
                first.goal_rev + 1,
                first.auth_epoch,
                first.stop_epoch,
            ),
            Err(StoreError::IntakeConflict { .. })
        ));
        assert_eq!(
            store.get_intake(&rid).expect("get").expect("row").status,
            IntakeStatus::Running
        );

        // Matching fence atomically returns ordinary Work to Queued for a fresh claim.
        store
            .release_work_for_retry(
                &lease,
                &rid,
                &first_attempt,
                first.goal_rev,
                first.auth_epoch,
                first.stop_epoch,
            )
            .expect("release for retry");
        let queued = store.get_intake(&rid).expect("get").expect("row");
        assert_eq!(queued.status, IntakeStatus::Queued);
        assert_eq!(queued.assigned_slot, None);
        assert_eq!(queued.lease_until_ms, None);
        assert_eq!(queued.attempt_id, None);
        assert_eq!(queued.submission_id, None);
        assert_eq!(queued.attempts, 1);

        let IntakeClaimOutcome::Claimed(second) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: rid.clone(),
                    submission_id: Some("sub-retry-2".to_owned()),
                    slot: Some(WorkSlotId::new(0).expect("slot 0")),
                    session_id: Some(SessionId::new("w-retry").expect("sid")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("second claim")
        else {
            panic!("expected second claim");
        };
        let second_attempt = second.attempt_id.clone().expect("second attempt");
        assert_ne!(second_attempt, first_attempt);
        assert_eq!(second.attempts, 2);
        store
            .bind_intake_execution(
                &lease,
                &rid,
                &second_attempt,
                &SessionId::new("w-retry").expect("sid"),
                "sub-retry-2",
                now,
            )
            .expect("bind second attempt");

        // Any unresolved or succeeded non-idempotent external op must block retry fail-closed.
        let op_key = OperationKey::new("op-non-idempotent-1").expect("op");
        store
            .record_external_op_intent(
                &lease,
                &ExternalOpIntentDraft {
                    op_key: op_key.clone(),
                    receipt_id: rid.clone(),
                    assignment_id: None,
                    attempt_id: second_attempt.clone(),
                    action_kind: "send_mail".to_owned(),
                    target_summary: "bob@example.com".to_owned(),
                    args_digest: ContentDigest::from_bytes(b"mail"),
                    now_ms: now,
                },
            )
            .expect("record intent");
        assert!(matches!(
            store.release_work_for_retry(
                &lease,
                &rid,
                &second_attempt,
                second.goal_rev,
                second.auth_epoch,
                second.stop_epoch,
            ),
            Err(StoreError::IntakeConflict { .. })
        ));
        store
            .settle_external_op(
                &lease,
                &ExternalOpSettleRequest {
                    op_key,
                    receipt_id: rid.clone(),
                    attempt_id: second_attempt.clone(),
                    state: ExternalOpState::Succeeded,
                    remote_id: Some("remote-1".to_owned()),
                    reconciliation_evidence: None,
                    reconciliation_proof: None,
                    now_ms: now,
                },
            )
            .expect("settle succeeded");
        assert!(matches!(
            store.release_work_for_retry(
                &lease,
                &rid,
                &second_attempt,
                second.goal_rev,
                second.auth_epoch,
                second.stop_epoch,
            ),
            Err(StoreError::IntakeConflict { .. })
        ));
        assert_eq!(
            store.get_intake(&rid).expect("get").expect("row").status,
            IntakeStatus::Running
        );
    }
}
