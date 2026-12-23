//! Attempt execution binding, lease renewal, expired-lease reclaim,
//! and terminal settlement short transactions for Schema v8 `unified_intake`.

use rusqlite::{OptionalExtension, params};

use super::{
    IntakeLeaseRenewRequest, IntakeRecord, IntakeSettleRequest, IntakeStatus,
    bump_visible_revision_in_tx, query_intake_by_id, read_scope_control_in_tx,
    validate_scope_text,
};
use crate::ids::{AttemptId, ContentDigest, ReceiptId, SessionId};
use crate::sqlite_runtime::RuntimeStore;
use crate::sqlite_runtime::host_execution_lock::HostExecutionLease;
use crate::store_error::{StoreError, StoreResult};

impl RuntimeStore {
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
            let row =
                query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "receipt not found for bind".to_owned(),
                    }
                })?;
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;
            if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                return Err(StoreError::IntakeConflict {
                    reason: "attempt invalidated by stop or auth revocation"
                        .to_owned(),
                });
            }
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
                       AND lease_until_ms > ?3",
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
    pub fn renew_intake_lease(
        &self,
        lease: &HostExecutionLease,
        req: &IntakeLeaseRenewRequest,
    ) -> StoreResult<IntakeRecord> {
        if req.lease_until_ms <= req.now_ms {
            return Err(StoreError::InvalidIdentifier {
                kind: "lease_until_ms",
                reason: "renewed lease_until_ms must exceed now_ms".to_owned(),
            });
        }
        let goal_rev_db = i64::try_from(req.goal_rev).unwrap_or(i64::MAX);
        let auth_epoch_db = i64::try_from(req.auth_epoch).unwrap_or(i64::MAX);
        let stop_epoch_db = i64::try_from(req.stop_epoch).unwrap_or(i64::MAX);

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let row = query_intake_by_id(&tx.tx, &req.receipt_id)?
                .ok_or_else(|| StoreError::IntakeConflict {
                    reason: "receipt not found for lease renew".to_owned(),
                })?;
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;
            if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                return Err(StoreError::IntakeConflict {
                    reason: "lease renew denied: scope stopped or auth revoked"
                        .to_owned(),
                });
            }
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
                        req.now_ms,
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
            if row.lease_until_ms.is_none_or(|until| until > now_ms) {
                return Err(StoreError::IntakeConflict {
                    reason: "lease has not expired yet".to_owned(),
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
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;

            let (next_status, next_avail, err_note) = if unresolved_ops > 0 {
                tx.tx
                    .execute(
                        "UPDATE external_op_intents
                         SET state = 'unknown',
                             reconciliation_evidence = COALESCE(reconciliation_evidence, 'lease_expired_in_flight'),
                             updated_at_ms = ?1
                         WHERE receipt_id = ?2 AND state = 'intent'",
                        params![now_ms, receipt_id.as_str()],
                    )
                    .map_err(StoreError::from_sqlite)?;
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

            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "reclaimed receipt missing".to_owned(),
                }
            })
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
            let row = query_intake_by_id(&tx.tx, &req.receipt_id)?.ok_or_else(
                || StoreError::IntakeConflict {
                    reason: "receipt not found for settle".to_owned(),
                },
            )?;
            if row.status.is_terminal() {
                return Err(StoreError::IntakeConflict {
                    reason: format!(
                        "late settle rejected: receipt already terminal ('{}')",
                        row.status.as_db_str()
                    ),
                });
            }
            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;
            if req.terminal_status != IntakeStatus::Cancelled
                && (row.stop_epoch < ctrl.stop_epoch
                    || row.auth_epoch < ctrl.auth_epoch)
            {
                return Err(StoreError::IntakeConflict {
                    reason:
                        "late settle rejected: scope stopped or auth revoked"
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
                         delivery_path = COALESCE(?2, delivery_path),
                         delivery_sha256 = COALESCE(?3, delivery_sha256),
                         error_summary = COALESCE(?4, error_summary),
                         updated_at_ms = ?5
                     WHERE receipt_id = ?6
                       AND status IN ('claimed', 'running')
                       AND attempt_id = ?7
                       AND goal_rev = ?8
                       AND auth_epoch = ?9
                       AND stop_epoch = ?10",
                    params![
                        req.terminal_status.as_db_str(),
                        req.delivery_path.as_deref(),
                        delivery_sha_hex.as_deref(),
                        req.error_summary.as_deref(),
                        req.now_ms,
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
                        "settle rejected: attempt, revision, or epoch mismatch"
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
                            req.now_ms
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }

            bump_visible_revision_in_tx(&tx.tx, req.now_ms)?;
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
