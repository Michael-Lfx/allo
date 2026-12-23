//! Revision invalidation, auth revocation, external operation reconciliation
//! ledger, durable stop scopes, and indexed restart recovery queries.

use rusqlite::{OptionalExtension, Row, params};

use super::{
    ExternalOpIntentDraft, ExternalOpRecord, ExternalOpState, INTAKE_COLUMNS,
    IntakeStatus, RestartIntakeSnapshot, SessionControlRecord, StopScopeReport,
    bump_visible_revision_in_tx, query_intake_by_id, read_intake_row,
    read_scope_control_in_tx, validate_scope_text,
};
use crate::ids::{
    AssignmentId, AttemptId, BoardTaskId, ContentDigest, OperationKey,
    ReceiptId,
};
use crate::sqlite_runtime::RuntimeStore;
use crate::sqlite_runtime::host_execution_lock::{
    HostExecutionLease, query_host_execution_lease_tx,
};
use crate::store_error::{StoreError, StoreResult};

const EXTERNAL_OP_COLUMNS: &str =
    "op_key, receipt_id, assignment_id, attempt_id,
    action_kind, target_summary, args_digest, state, remote_id,
    reconciliation_evidence, recorded_at_ms, updated_at_ms";

impl RuntimeStore {
    /// Returns the current monotonic `visible_revision` persisted in `runtime_revisions`.
    pub fn visible_revision(&self) -> StoreResult<u64> {
        let conn = self.lock_conn()?;
        let rev: i64 = conn
            .query_row(
                "SELECT visible_revision FROM runtime_revisions WHERE singleton_id = 1",
                [],
                |r| r.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(u64::try_from(rev).unwrap_or(0))
    }

    /// Cancels all non-terminal (`prepared`, `queued`, `claimed`, `running`)
    /// receipts for `board_task_id` whose `goal_rev < new_goal_rev`.
    pub fn invalidate_intake_for_revision(
        &self,
        lease: &HostExecutionLease,
        board_task_id: &BoardTaskId,
        new_goal_rev: u64,
        now_ms: i64,
    ) -> StoreResult<usize> {
        if new_goal_rev == 0 {
            return Err(StoreError::InvalidIdentifier {
                kind: "goal_rev",
                reason: "new_goal_rev must be >= 1".to_owned(),
            });
        }
        let rev_db = i64::try_from(new_goal_rev).unwrap_or(i64::MAX);
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'cancelled',
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         error_summary = COALESCE(error_summary, 'invalidated_by_goal_revision'),
                         updated_at_ms = ?1
                     WHERE board_task_id = ?2
                       AND goal_rev < ?3
                       AND status IN ('prepared', 'queued', 'claimed', 'running')",
                    params![now_ms, board_task_id.as_str(), rev_db],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected > 0 {
                bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            }
            Ok(affected)
        })
    }

    /// Increments `auth_epoch` for `(root_session_id, scope_key)` and cancels
    /// all non-terminal receipts issued under older authorization epochs.
    pub fn revoke_scope_auth_epoch(
        &self,
        lease: &HostExecutionLease,
        root_session_id: &str,
        scope_key: &str,
        now_ms: i64,
    ) -> StoreResult<SessionControlRecord> {
        validate_scope_text("root_session_id", root_session_id)?;
        validate_scope_text("scope_key", scope_key)?;
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let prev =
                read_scope_control_in_tx(&tx.tx, root_session_id, scope_key)?;
            let next_auth = prev.auth_epoch.saturating_add(1);
            let next_auth_db = i64::try_from(next_auth).unwrap_or(i64::MAX);
            let stop_db = i64::try_from(prev.stop_epoch).unwrap_or(i64::MAX);

            tx.tx
                .execute(
                    "INSERT INTO session_control_state (
                        root_session_id, scope_key, stop_epoch, auth_epoch,
                        last_stop_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(root_session_id, scope_key) DO UPDATE SET
                        auth_epoch = excluded.auth_epoch,
                        updated_at_ms = excluded.updated_at_ms",
                    params![
                        root_session_id,
                        scope_key,
                        stop_db,
                        next_auth_db,
                        prev.last_stop_at_ms,
                        now_ms,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;

            tx.tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'cancelled',
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         error_summary = COALESCE(error_summary, 'revoked_by_auth_epoch'),
                         updated_at_ms = ?1
                     WHERE root_session_id = ?2
                       AND scope_key = ?3
                       AND auth_epoch < ?4
                       AND status IN ('prepared', 'queued', 'claimed', 'running')",
                    params![now_ms, root_session_id, scope_key, next_auth_db],
                )
                .map_err(StoreError::from_sqlite)?;

            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            read_scope_control_in_tx(&tx.tx, root_session_id, scope_key)
        })
    }

    /// Records a pre-execution external operation intent keyed by stable `op_key`.
    ///
    /// Blocks blind retries whenever `op_key` is already in `intent`, `unknown`,
    /// `succeeded`, or `failed` state, or when re-recording a `confirmed_not_applied`
    /// key with a mismatched `args_digest`. Only an explicitly reconciled
    /// `confirmed_not_applied` entry with an identical `args_digest` may transition
    /// back to `intent` for a fresh active attempt.
    pub fn record_external_op_intent(
        &self,
        lease: &HostExecutionLease,
        draft: &ExternalOpIntentDraft,
    ) -> StoreResult<ExternalOpRecord> {
        validate_scope_text("action_kind", &draft.action_kind)?;
        validate_scope_text("target_summary", &draft.target_summary)?;
        let digest_hex = draft.args_digest.to_hex();

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let existing_op = query_external_op_by_key(&tx.tx, &draft.op_key)?;
            if let Some(existing) = &existing_op {
                let can_reexecute = existing.state
                    == ExternalOpState::ConfirmedNotApplied
                    && existing.args_digest == draft.args_digest;
                if !can_reexecute {
                    return Err(StoreError::InvalidOperationState {
                        op_key: draft.op_key.as_str().to_owned(),
                        reason: format!(
                            "external operation already recorded with state '{}' (blind retry or payload drift forbidden)",
                            existing.state.as_db_str()
                        ),
                    });
                }
            }

            let row =
                query_intake_by_id(&tx.tx, &draft.receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "receipt not found for external op intent"
                            .to_owned(),
                    }
                })?;
            if !matches!(row.status, IntakeStatus::Claimed | IntakeStatus::Running)
                || row.attempt_id.as_ref() != Some(&draft.attempt_id)
            {
                return Err(StoreError::IntakeConflict {
                    reason: "external op intent requires active matching attempt"
                        .to_owned(),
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
                    reason: "external op intent blocked: scope stopped or revoked"
                        .to_owned(),
                });
            }

            if existing_op.is_some() {
                tx.tx
                    .execute(
                        "UPDATE external_op_intents
                         SET receipt_id = ?1,
                             assignment_id = ?2,
                             attempt_id = ?3,
                             action_kind = ?4,
                             target_summary = ?5,
                             state = 'intent',
                             remote_id = NULL,
                             reconciliation_evidence = NULL,
                             updated_at_ms = ?6
                         WHERE op_key = ?7
                           AND state = 'confirmed_not_applied'
                           AND args_digest = ?8",
                        params![
                            draft.receipt_id.as_str(),
                            draft.assignment_id.as_ref().map(AssignmentId::as_str),
                            draft.attempt_id.as_str(),
                            &draft.action_kind,
                            &draft.target_summary,
                            draft.now_ms,
                            draft.op_key.as_str(),
                            &digest_hex,
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            } else {
                tx.tx
                    .execute(
                        "INSERT INTO external_op_intents (
                            op_key, receipt_id, assignment_id, attempt_id,
                            action_kind, target_summary, args_digest, state,
                            remote_id, reconciliation_evidence, recorded_at_ms, updated_at_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'intent', NULL, NULL, ?8, ?8)",
                        params![
                            draft.op_key.as_str(),
                            draft.receipt_id.as_str(),
                            draft.assignment_id.as_ref().map(AssignmentId::as_str),
                            draft.attempt_id.as_str(),
                            &draft.action_kind,
                            &draft.target_summary,
                            &digest_hex,
                            draft.now_ms,
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }

            bump_visible_revision_in_tx(&tx.tx, draft.now_ms)?;
            query_external_op_by_key(&tx.tx, &draft.op_key)?.ok_or_else(|| {
                StoreError::InvalidOperationState {
                    op_key: draft.op_key.as_str().to_owned(),
                    reason: "recorded external op missing".to_owned(),
                }
            })
        })
    }

    /// Updates an existing external operation entry with its resolved or unknown outcome.
    pub fn settle_external_op(
        &self,
        lease: &HostExecutionLease,
        op_key: &OperationKey,
        state: ExternalOpState,
        remote_id: Option<&str>,
        reconciliation_evidence: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<ExternalOpRecord> {
        if state == ExternalOpState::Intent {
            return Err(StoreError::InvalidOperationState {
                op_key: op_key.as_str().to_owned(),
                reason: "cannot transition external op back to 'intent'"
                    .to_owned(),
            });
        }
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let existing = query_external_op_by_key(&tx.tx, op_key)?.ok_or_else(
                || StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: "external operation not found".to_owned(),
                },
            )?;
            if !matches!(
                existing.state,
                ExternalOpState::Intent | ExternalOpState::Unknown
            ) {
                return Err(StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: format!(
                        "external op already finalized as '{}'",
                        existing.state.as_db_str()
                    ),
                });
            }
            tx.tx
                .execute(
                    "UPDATE external_op_intents
                     SET state = ?1,
                         remote_id = COALESCE(?2, remote_id),
                         reconciliation_evidence = COALESCE(?3, reconciliation_evidence),
                         updated_at_ms = ?4
                     WHERE op_key = ?5",
                    params![
                        state.as_db_str(),
                        remote_id,
                        reconciliation_evidence,
                        now_ms,
                        op_key.as_str(),
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_external_op_by_key(&tx.tx, op_key)?.ok_or_else(|| {
                StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: "settled external op missing".to_owned(),
                }
            })
        })
    }

    /// Marks an external operation `Unknown` with explicit reconciliation evidence
    /// and transitions its owning active intake row to `NeedsVerification` in one tx.
    pub fn mark_external_op_unknown(
        &self,
        lease: &HostExecutionLease,
        op_key: &OperationKey,
        reconciliation_evidence: &str,
        now_ms: i64,
    ) -> StoreResult<ExternalOpRecord> {
        if reconciliation_evidence.trim().is_empty() {
            return Err(StoreError::InvalidOperationState {
                op_key: op_key.as_str().to_owned(),
                reason: "reconciliation_evidence must be non-empty".to_owned(),
            });
        }
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let existing = query_external_op_by_key(&tx.tx, op_key)?.ok_or_else(
                || StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: "external operation not found".to_owned(),
                },
            )?;
            if !matches!(
                existing.state,
                ExternalOpState::Intent | ExternalOpState::Unknown
            ) {
                return Err(StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: format!(
                        "external op already finalized as '{}'",
                        existing.state.as_db_str()
                    ),
                });
            }
            tx.tx
                .execute(
                    "UPDATE external_op_intents
                     SET state = 'unknown',
                         reconciliation_evidence = ?1,
                         updated_at_ms = ?2
                     WHERE op_key = ?3",
                    params![reconciliation_evidence, now_ms, op_key.as_str()],
                )
                .map_err(StoreError::from_sqlite)?;
            tx.tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'needs_verification',
                         assigned_slot = NULL,
                         lease_until_ms = NULL,
                         error_summary = COALESCE(error_summary, 'external_op_outcome_unknown'),
                         updated_at_ms = ?1
                     WHERE receipt_id = ?2
                       AND status IN ('claimed', 'running')",
                    params![now_ms, existing.receipt_id.as_str()],
                )
                .map_err(StoreError::from_sqlite)?;
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_external_op_by_key(&tx.tx, op_key)?.ok_or_else(|| {
                StoreError::InvalidOperationState {
                    op_key: op_key.as_str().to_owned(),
                    reason: "unknown external op missing".to_owned(),
                }
            })
        })
    }

    /// Loads one external operation record by stable `op_key`.
    pub fn get_external_op(
        &self,
        op_key: &OperationKey,
    ) -> StoreResult<Option<ExternalOpRecord>> {
        let conn = self.lock_conn()?;
        query_external_op_by_key(&conn, op_key)
    }

    /// Lists all unresolved (`intent` / `unknown`) external operations via the
    /// partial `idx_external_op_intents_unresolved` index.
    pub fn list_unresolved_external_ops(
        &self,
    ) -> StoreResult<Vec<ExternalOpRecord>> {
        let conn = self.lock_conn()?;
        list_unresolved_external_ops_on_conn(&conn)
    }

    /// Atomically persists a stop scope for `(root_session_id, scope_key)`:
    /// 1. Increments `session_control_state.stop_epoch`.
    /// 2. Cancels every `Prepared | Queued | Claimed | Running` `unified_intake`
    ///    row belonging to older epochs in that scope.
    /// 3. Converges linked `task_assignments` and `work_queue` rows.
    /// 4. Preserves reconciliation evidence for in-flight external ops (`intent -> unknown`).
    /// 5. Leaves independent post-stop inputs (accepted under the new epoch) unharmed.
    pub fn persist_stop_scope(
        &self,
        lease: &HostExecutionLease,
        root_session_id: &str,
        scope_key: &str,
        now_ms: i64,
    ) -> StoreResult<StopScopeReport> {
        validate_scope_text("root_session_id", root_session_id)?;
        validate_scope_text("scope_key", scope_key)?;

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let prev =
                read_scope_control_in_tx(&tx.tx, root_session_id, scope_key)?;
            let new_stop_epoch = prev.stop_epoch.saturating_add(1);
            let new_stop_db = i64::try_from(new_stop_epoch).unwrap_or(i64::MAX);
            let auth_db = i64::try_from(prev.auth_epoch).unwrap_or(i64::MAX);

            tx.tx
                .execute(
                    "INSERT INTO session_control_state (
                        root_session_id, scope_key, stop_epoch, auth_epoch,
                        last_stop_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                     ON CONFLICT(root_session_id, scope_key) DO UPDATE SET
                        stop_epoch = excluded.stop_epoch,
                        last_stop_at_ms = excluded.last_stop_at_ms,
                        updated_at_ms = excluded.updated_at_ms",
                    params![
                        root_session_id,
                        scope_key,
                        new_stop_db,
                        auth_db,
                        now_ms,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;

            // Snapshot affected receipt_ids & linked assignment_ids before status update.
            let mut affected_receipts: Vec<(String, Option<String>)> =
                Vec::new();
            {
                let mut stmt = tx
                    .tx
                    .prepare(
                        "SELECT receipt_id, assignment_id
                         FROM unified_intake
                         WHERE root_session_id = ?1
                           AND scope_key = ?2
                           AND stop_epoch < ?3
                           AND status IN ('prepared', 'queued', 'claimed', 'running')",
                    )
                    .map_err(StoreError::from_sqlite)?;
                let mut rows = stmt
                    .query(params![root_session_id, scope_key, new_stop_db])
                    .map_err(StoreError::from_sqlite)?;
                while let Some(row) =
                    rows.next().map_err(StoreError::from_sqlite)?
                {
                    affected_receipts.push((
                        row.get::<_, String>(0)
                            .map_err(StoreError::from_sqlite)?,
                        row.get::<_, Option<String>>(1)
                            .map_err(StoreError::from_sqlite)?,
                    ));
                }
            }

            let mut cancelled_intake_count = 0_usize;
            let mut cancelled_assignment_count = 0_usize;
            let mut cancelled_work_queue_count = 0_usize;
            let mut preserved_unresolved_ops = 0_usize;
            let mut handled_assignments = std::collections::HashSet::new();

            for (receipt_id, assignment_id) in &affected_receipts {
                // Preserve reconciliation evidence for any in-flight external op BEFORE
                // transitioning intake/assignment state so uncertain ops stay visible.
                tx.tx
                    .execute(
                        "UPDATE external_op_intents
                         SET state = 'unknown',
                             reconciliation_evidence = COALESCE(reconciliation_evidence, 'stopped_while_in_flight'),
                             updated_at_ms = ?1
                         WHERE receipt_id = ?2 AND state = 'intent'",
                        params![now_ms, receipt_id],
                    )
                    .map_err(StoreError::from_sqlite)?;

                let unresolved: i64 = tx
                    .tx
                    .query_row(
                        "SELECT COUNT(*) FROM external_op_intents
                         WHERE receipt_id = ?1 AND state IN ('intent', 'unknown')",
                        params![receipt_id],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from_sqlite)?;
                let has_unresolved = unresolved > 0;
                preserved_unresolved_ops = preserved_unresolved_ops
                    .saturating_add(usize::try_from(unresolved).unwrap_or(0));

                let next_intake_status = if has_unresolved {
                    "needs_verification"
                } else {
                    "cancelled"
                };
                let fallback_err = if has_unresolved {
                    "stopped_with_unresolved_external_op"
                } else {
                    "stopped_by_scope"
                };
                cancelled_intake_count += tx
                    .tx
                    .execute(
                        "UPDATE unified_intake
                         SET status = ?1,
                             assigned_slot = NULL,
                             lease_until_ms = NULL,
                             error_summary = COALESCE(error_summary, ?2),
                             updated_at_ms = ?3
                         WHERE receipt_id = ?4
                           AND status IN ('prepared', 'queued', 'claimed', 'running')",
                        params![
                            next_intake_status,
                            fallback_err,
                            now_ms,
                            receipt_id,
                        ],
                    )
                    .map_err(StoreError::from_sqlite)?;

                if let Some(aid) = assignment_id {
                    handled_assignments.insert(aid.clone());
                    let assignment_outcome = if has_unresolved {
                        "uncertain"
                    } else {
                        "cancelled"
                    };
                    let linked_work_receipt: Option<String> = tx
                        .tx
                        .query_row(
                            "SELECT receipt_id FROM task_assignments WHERE assignment_id = ?1",
                            params![aid],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(StoreError::from_sqlite)?
                        .flatten();
                    cancelled_assignment_count += tx
                        .tx
                        .execute(
                            "UPDATE task_assignments
                             SET phase = 'cancelled',
                                 ready = 0,
                                 outcome = CASE
                                     WHEN attempt_id IS NOT NULL AND outcome IS NULL THEN ?1
                                     ELSE outcome
                                 END,
                                 row_rev = row_rev + 1
                             WHERE assignment_id = ?2
                               AND phase IN ('prepared', 'reserved', 'bound')",
                            params![assignment_outcome, aid],
                        )
                        .map_err(StoreError::from_sqlite)?;
                    if let Some(wq_rid) = linked_work_receipt
                        && wq_rid != *receipt_id
                    {
                        cancelled_work_queue_count += tx
                            .tx
                            .execute(
                                "UPDATE work_queue
                                 SET status = 'cancelled',
                                     assigned_slot = NULL,
                                     updated_at_ms = ?1
                                 WHERE task_id = ?2
                                   AND status IN ('queued', 'running')",
                                params![now_ms, wq_rid],
                            )
                            .map_err(StoreError::from_sqlite)?;
                    }
                }

                cancelled_work_queue_count += tx
                    .tx
                    .execute(
                        "UPDATE work_queue
                         SET status = 'cancelled',
                             assigned_slot = NULL,
                             updated_at_ms = ?1
                         WHERE task_id = ?2
                           AND status IN ('queued', 'running')",
                        params![now_ms, receipt_id],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }

            // Also converge any active `task_assignments` (Prepared/Reserved/Bound)
            // belonging to `(root_session_id, scope_key)` even before a `unified_intake`
            // row exists or when keyed by a different `receipt_id`.
            let mut scope_assignments: Vec<(String, Option<String>)> =
                Vec::new();
            {
                let mut stmt = tx
                    .tx
                    .prepare(
                        "SELECT a.assignment_id, a.receipt_id
                         FROM task_assignments a
                         JOIN router_tasks t ON t.task_id = a.task_id
                         WHERE t.root_session_id = ?1
                           AND t.scope_key = ?2
                           AND a.phase IN ('prepared', 'reserved', 'bound')",
                    )
                    .map_err(StoreError::from_sqlite)?;
                let mut rows = stmt
                    .query(params![root_session_id, scope_key])
                    .map_err(StoreError::from_sqlite)?;
                while let Some(row) =
                    rows.next().map_err(StoreError::from_sqlite)?
                {
                    scope_assignments.push((
                        row.get::<_, String>(0)
                            .map_err(StoreError::from_sqlite)?,
                        row.get::<_, Option<String>>(1)
                            .map_err(StoreError::from_sqlite)?,
                    ));
                }
            }
            for (aid, wq_rid) in scope_assignments {
                if !handled_assignments.insert(aid.clone()) {
                    continue;
                }
                tx.tx
                    .execute(
                        "UPDATE external_op_intents
                         SET state = 'unknown',
                             reconciliation_evidence = COALESCE(reconciliation_evidence, 'stopped_while_in_flight'),
                             updated_at_ms = ?1
                         WHERE assignment_id = ?2 AND state = 'intent'",
                        params![now_ms, aid],
                    )
                    .map_err(StoreError::from_sqlite)?;
                let unresolved_for_aid: i64 = tx
                    .tx
                    .query_row(
                        "SELECT COUNT(*) FROM external_op_intents
                         WHERE assignment_id = ?1 AND state IN ('intent', 'unknown')",
                        params![aid],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from_sqlite)?;
                preserved_unresolved_ops = preserved_unresolved_ops
                    .saturating_add(
                        usize::try_from(unresolved_for_aid).unwrap_or(0),
                    );
                let outcome = if unresolved_for_aid > 0 {
                    "uncertain"
                } else {
                    "cancelled"
                };
                cancelled_assignment_count += tx
                    .tx
                    .execute(
                        "UPDATE task_assignments
                         SET phase = 'cancelled',
                             ready = 0,
                             outcome = CASE
                                 WHEN attempt_id IS NOT NULL AND outcome IS NULL THEN ?1
                                 ELSE outcome
                             END,
                             row_rev = row_rev + 1
                         WHERE assignment_id = ?2
                           AND phase IN ('prepared', 'reserved', 'bound')",
                        params![outcome, aid],
                    )
                    .map_err(StoreError::from_sqlite)?;
                if let Some(rid) = wq_rid {
                    cancelled_work_queue_count += tx
                        .tx
                        .execute(
                            "UPDATE work_queue
                             SET status = 'cancelled',
                                 assigned_slot = NULL,
                                 updated_at_ms = ?1
                             WHERE task_id = ?2
                               AND status IN ('queued', 'running')",
                            params![now_ms, rid],
                        )
                        .map_err(StoreError::from_sqlite)?;
                }
            }

            let visible_revision =
                bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            Ok(StopScopeReport {
                root_session_id: root_session_id.to_owned(),
                scope_key: scope_key.to_owned(),
                new_stop_epoch,
                cancelled_intake_count,
                cancelled_assignment_count,
                cancelled_work_queue_count,
                preserved_unresolved_ops,
                visible_revision,
            })
        })
    }

    /// Reads the persisted control state for `(root_session_id, scope_key)`.
    pub fn get_session_control_state(
        &self,
        root_session_id: &str,
        scope_key: &str,
    ) -> StoreResult<SessionControlRecord> {
        let conn = self.lock_conn()?;
        read_scope_control_in_tx(&conn, root_session_id, scope_key)
    }

    /// Loads an indexed post-restart snapshot covering active/pending intake,
    /// expired leases, unresolved external operations, control epochs, and host lease.
    pub fn query_intake_after_restart(
        &self,
        now_ms: i64,
    ) -> StoreResult<RestartIntakeSnapshot> {
        let conn = self.lock_conn()?;

        let mut active_or_pending = Vec::new();
        for status in [
            "prepared",
            "queued",
            "claimed",
            "running",
            "needs_verification",
        ] {
            let sql = format!(
                "SELECT {INTAKE_COLUMNS}
                 FROM unified_intake
                 WHERE status IN ('prepared', 'queued', 'claimed', 'running', 'needs_verification')
                   AND status = ?1
                 ORDER BY created_at_ms ASC, receipt_id ASC"
            );
            let mut stmt =
                conn.prepare(&sql).map_err(StoreError::from_sqlite)?;
            let rows = stmt
                .query_map(params![status], read_intake_row)
                .map_err(StoreError::from_sqlite)?;
            for item in rows {
                active_or_pending.push(item.map_err(StoreError::from_sqlite)??);
            }
        }

        let expired_sql = format!(
            "SELECT {INTAKE_COLUMNS}
             FROM unified_intake
             WHERE status IN ('claimed', 'running')
               AND lease_until_ms <= ?1
             ORDER BY lease_until_ms ASC"
        );
        let mut expired_stmt = conn
            .prepare(&expired_sql)
            .map_err(StoreError::from_sqlite)?;
        let expired_rows = expired_stmt
            .query_map(params![now_ms], read_intake_row)
            .map_err(StoreError::from_sqlite)?;
        let mut expired_leases = Vec::new();
        for item in expired_rows {
            expired_leases.push(item.map_err(StoreError::from_sqlite)??);
        }
        drop(expired_stmt);

        let unresolved_external_ops =
            list_unresolved_external_ops_on_conn(&conn)?;

        let mut ctrl_stmt = conn
            .prepare(
                "SELECT root_session_id, scope_key, stop_epoch, auth_epoch,
                        last_stop_at_ms, updated_at_ms
                 FROM session_control_state
                 ORDER BY root_session_id ASC, scope_key ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let ctrl_rows = ctrl_stmt
            .query_map([], |r| {
                Ok(SessionControlRecord {
                    root_session_id: r.get(0)?,
                    scope_key: r.get(1)?,
                    stop_epoch: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                    auth_epoch: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(1),
                    last_stop_at_ms: r.get(4)?,
                    updated_at_ms: r.get(5)?,
                })
            })
            .map_err(StoreError::from_sqlite)?;
        let mut control_states = Vec::new();
        for item in ctrl_rows {
            control_states.push(item.map_err(StoreError::from_sqlite)?);
        }
        drop(ctrl_stmt);

        let host_lease = query_host_execution_lease_tx(&conn)?;
        let rev_raw: i64 = conn
            .query_row(
                "SELECT visible_revision FROM runtime_revisions WHERE singleton_id = 1",
                [],
                |r| r.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        drop(conn);

        Ok(RestartIntakeSnapshot {
            active_or_pending,
            expired_leases,
            unresolved_external_ops,
            control_states,
            host_lease,
            visible_revision: u64::try_from(rev_raw).unwrap_or(0),
        })
    }
}

fn query_external_op_by_key(
    conn: &rusqlite::Connection,
    op_key: &OperationKey,
) -> StoreResult<Option<ExternalOpRecord>> {
    let sql = format!(
        "SELECT {EXTERNAL_OP_COLUMNS} FROM external_op_intents WHERE op_key = ?1"
    );
    conn.query_row(&sql, params![op_key.as_str()], read_external_op_row)
        .optional()
        .map_err(StoreError::from_sqlite)?
        .transpose()
}

fn list_unresolved_external_ops_on_conn(
    conn: &rusqlite::Connection,
) -> StoreResult<Vec<ExternalOpRecord>> {
    let sql = format!(
        "SELECT {EXTERNAL_OP_COLUMNS}
         FROM external_op_intents
         WHERE state IN ('intent', 'unknown')
         ORDER BY updated_at_ms ASC"
    );
    let mut stmt = conn.prepare(&sql).map_err(StoreError::from_sqlite)?;
    let rows = stmt
        .query_map([], read_external_op_row)
        .map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(StoreError::from_sqlite)??);
    }
    Ok(out)
}

fn read_external_op_row(
    row: &Row<'_>,
) -> rusqlite::Result<StoreResult<ExternalOpRecord>> {
    let op_key_raw: String = row.get(0)?;
    let receipt_raw: String = row.get(1)?;
    let assignment_raw: Option<String> = row.get(2)?;
    let attempt_raw: String = row.get(3)?;
    let action_kind: String = row.get(4)?;
    let target_summary: String = row.get(5)?;
    let args_digest_raw: String = row.get(6)?;
    let state_raw: String = row.get(7)?;
    let remote_id: Option<String> = row.get(8)?;
    let reconciliation_evidence: Option<String> = row.get(9)?;
    let recorded_at_ms: i64 = row.get(10)?;
    let updated_at_ms: i64 = row.get(11)?;

    let parsed = (|| -> StoreResult<ExternalOpRecord> {
        Ok(ExternalOpRecord {
            op_key: OperationKey::new(op_key_raw)?,
            receipt_id: ReceiptId::new(receipt_raw)?,
            assignment_id: assignment_raw.map(AssignmentId::new).transpose()?,
            attempt_id: AttemptId::new(attempt_raw)?,
            action_kind,
            target_summary,
            args_digest: ContentDigest::from_hex(&args_digest_raw)?,
            state: ExternalOpState::from_db_str(&state_raw)?,
            remote_id,
            reconciliation_evidence,
            recorded_at_ms,
            updated_at_ms,
        })
    })();
    Ok(parsed)
}
