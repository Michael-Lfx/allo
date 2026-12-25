//! Same-DB short transactions for Schema v8 unified intake acceptance,
//! ready-queue scan, and targeted conditional claim.

mod control;

pub(super) fn cancel_receipt(
    conn: &rusqlite::Connection,
    receipt: &str,
    now: i64,
) -> StoreResult<()> {
    conn.execute("UPDATE external_op_intents SET state='unknown',updated_at_ms=?2 WHERE receipt_id=?1 AND state='intent'",params![receipt,now])?;
    conn.execute("UPDATE unified_intake SET status=CASE WHEN EXISTS(SELECT 1 FROM external_op_intents WHERE receipt_id=?1 AND state='unknown') THEN 'needs_verification' ELSE 'cancelled' END,assigned_slot=NULL,lease_until_ms=NULL,updated_at_ms=?2
        WHERE receipt_id=?1 AND status IN ('prepared','queued','claimed','running')",params![receipt,now])?;
    Ok(())
}

mod lifecycle;
mod receipt_state;
pub use receipt_state::{ReceiptChange, ReceiptSnapshot};
mod types;

pub use control::{ExternalOpReconciliationProof, ExternalOpSettleRequest};
pub use types::{
    AcceptOutcome, ExternalOpIntentDraft, ExternalOpRecord, ExternalOpState,
    IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft, IntakeKind,
    IntakeLeaseRenewRequest, IntakeRecord, IntakeSettleRequest, IntakeStatus,
    RestartIntakeSnapshot, SessionControlRecord, StopScopeReport,
};

use rusqlite::{OptionalExtension, Row, Transaction, params};

use super::RuntimeStore;
use super::host_execution_lock::HostExecutionLease;
use crate::ids::{
    AssignmentId, AttemptId, BoardTaskId, ContentDigest, OperationKey,
    ReceiptId, SessionId, WorkSlotId,
};
use crate::store_error::{StoreError, StoreResult};

pub(super) const LEGACY_SCOPE: &str = "__local_work_queue_v1";
const INTAKE_COLUMNS: &str = "receipt_id, kind, root_session_id, scope_key, request_key,
    payload_digest, board_task_id, assignment_id, operation_key, goal_rev, auth_epoch,
    stop_epoch, priority, status, assigned_slot, session_id, attempt_id, submission_id,
    lease_until_ms, available_at_ms, attempts, delivery_path, delivery_sha256,
    error_summary, created_at_ms, updated_at_ms";

impl IntakeRecord {
    /// Returns `true` when this row belongs to the legacy low-level
    /// `work_queue` compatibility scope rather than a real session/project scope.
    #[must_use]
    pub fn is_legacy_work_scope(&self) -> bool {
        self.scope_key == LEGACY_SCOPE
    }
}

impl RuntimeStore {
    // Sample only after BEGIN IMMEDIATE. A wait for either lock can outlive
    // the lease, and a wall-clock rollback must not predate the request.
    pub(super) fn intake_now_ms(&self, requested_ms: i64) -> i64 {
        requested_ms.max((self.intake_clock)())
    }

    /// Override the epoch-millisecond clock before sharing a store. Lease
    /// deadlines and request timestamps must use this same time domain.
    #[must_use]
    pub fn with_intake_clock(
        mut self,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        self.intake_clock = Box::new(clock);
        self
    }

    /// Atomically accepts a user input or background work item into `unified_intake`
    /// + `intake_payloads` within a single `WAL + FULL` short write transaction.
    ///
    /// Replaying the same `(root_session_id, scope_key, request_key)` with an
    /// identical payload digest returns [`AcceptOutcome::Replayed`] with the
    /// original receipt; replaying with a different payload digest fails closed
    /// with [`StoreError::PayloadConflict`].
    pub fn accept_intake(
        &self,
        lease: &HostExecutionLease,
        draft: &IntakeDraft,
    ) -> StoreResult<AcceptOutcome> {
        self.accept_with_scope(lease, draft, None)
    }

    pub fn accept_scoped_work(
        &self,
        lease: &HostExecutionLease,
        draft: &IntakeDraft,
        resource: &super::TaskScopeRecord,
    ) -> StoreResult<AcceptOutcome> {
        if draft.kind != IntakeKind::Work
            || resource.task_id.as_str() != draft.receipt_id.as_str()
        {
            return Err(StoreError::RouterTaskConflict);
        }
        self.accept_with_scope(lease, draft, Some(resource))
    }

    fn accept_with_scope(
        &self,
        lease: &HostExecutionLease,
        draft: &IntakeDraft,
        resource: Option<&super::TaskScopeRecord>,
    ) -> StoreResult<AcceptOutcome> {
        validate_scope_text("root_session_id", &draft.root_session_id)?;
        validate_scope_text("scope_key", &draft.scope_key)?;
        validate_scope_text("request_key", &draft.request_key)?;
        if draft.goal_rev == 0 {
            return Err(StoreError::InvalidIdentifier {
                kind: "goal_rev",
                reason: "goal_rev must be >= 1".to_owned(),
            });
        }
        if !matches!(
            draft.initial_status,
            IntakeStatus::Prepared | IntakeStatus::Queued
        ) {
            return Err(StoreError::InvalidIdentifier {
                kind: "IntakeStatus",
                reason:
                    "accept_intake initial_status must be prepared or queued"
                        .to_owned(),
            });
        }

        if draft.assignment_id.is_some() {
            return Err(StoreError::IntakeConflict {
                reason: "assignment intake requires bind_assignment".to_owned(),
            });
        }
        if draft.scope_key == LEGACY_SCOPE {
            return Err(StoreError::RouterTaskConflict);
        }
        let digest = ContentDigest::from_bytes(draft.payload_body.as_bytes());

        let payload_bytes =
            i64::try_from(draft.payload_body.len()).unwrap_or(i64::MAX);
        let goal_rev_db = i64::try_from(draft.goal_rev).unwrap_or(i64::MAX);

        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;

            let outcome=Self::insert_intake(tx, draft, &digest, payload_bytes, goal_rev_db)?;
            if let Some(record)=resource{
                if matches!(outcome, AcceptOutcome::Accepted(_)){tx.register_task_scope(record)?;}
                else if !tx.tx.query_row("SELECT EXISTS(SELECT 1 FROM task_scopes WHERE task_id=?1 AND root_locator=?2 AND members_json=?3 AND resource_kind=?4)",params![outcome.record().receipt_id.as_str(),record.root_locator,record.members_json,record.resource_kind.as_db_str()],|r|r.get::<_,bool>(0))?{
                    return Err(StoreError::RouterTaskConflict);
                }
            }
            if resource.is_none() && matches!(outcome,AcceptOutcome::Replayed(_)) && draft.kind==IntakeKind::Work
                && tx.tx.query_row("SELECT EXISTS(SELECT 1 FROM task_scopes WHERE task_id=?1)",[outcome.record().receipt_id.as_str()],|r|r.get::<_,bool>(0))?{
                return Err(StoreError::RouterTaskConflict);
            }
            Ok(outcome)
        })
    }

    pub(super) fn insert_intake(
        tx: &super::ShortWriteTx<'_>,
        draft: &IntakeDraft,
        digest: &ContentDigest,
        payload_bytes: i64,
        goal_rev_db: i64,
    ) -> StoreResult<AcceptOutcome> {
        let conflicts=tx.tx.query_row("SELECT EXISTS(SELECT 1 FROM receipt_snapshots WHERE receipt_id=?1 AND
            (work<>?2 OR (root_session_id IS NOT NULL AND root_session_id<>?3) OR assignment_id IS NOT ?4))",
            params![draft.receipt_id.as_str(),draft.kind==IntakeKind::Work,draft.root_session_id,draft.assignment_id.as_ref().map(AssignmentId::as_str)],|r|r.get::<_,bool>(0))?;
        if conflicts {
            return Err(StoreError::RouterTaskConflict);
        }
        let digest_hex = digest.to_hex();
        if draft.board_task_id.is_some() || draft.assignment_id.is_some() {
            let owns_task: bool = tx.tx.query_row(
                    "SELECT EXISTS (
                        SELECT 1 FROM router_tasks t
                        WHERE t.task_id = COALESCE(?1, (SELECT task_id FROM task_assignments WHERE assignment_id = ?2))
                          AND t.root_session_id = ?3 AND t.scope_key = ?4
                          AND (?2 IS NULL OR EXISTS (
                              SELECT 1 FROM task_assignments a
                              WHERE a.assignment_id = ?2 AND a.task_id = t.task_id
                          ))
                    )",
                    params![draft.board_task_id.as_ref().map(BoardTaskId::as_str),
                        draft.assignment_id.as_ref().map(AssignmentId::as_str),
                        draft.root_session_id, draft.scope_key],
                    |row| row.get(0),
                ).map_err(StoreError::from_sqlite)?;
            if !owns_task {
                return Err(StoreError::IntakeConflict {
                        reason: "intake task or assignment does not belong to the requested scope".to_owned(),
                    });
            }
        }
        if let Some(existing) = query_intake_by_request_key(
            &tx.tx,
            &draft.root_session_id,
            &draft.scope_key,
            &draft.request_key,
        )? {
            if existing.payload_digest == *digest
                && existing.kind == draft.kind
                && existing.assignment_id == draft.assignment_id
                && existing.board_task_id == draft.board_task_id
                && existing.goal_rev == draft.goal_rev
                && existing.operation_key == draft.operation_key
                && (draft.kind != IntakeKind::Work
                    || draft.session_id.is_none()
                    || existing.session_id == draft.session_id)
            {
                return Ok(AcceptOutcome::Replayed(existing));
            }
            return Err(StoreError::PayloadConflict {
                scope_key: draft.scope_key.clone(),
                request_key: draft.request_key.clone(),
            });
        }

        if draft.kind == IntakeKind::Work {
            tx.ensure_queue_has_capacity()?;
        }
        let ctrl = read_scope_control_in_tx(
            &tx.tx,
            &draft.root_session_id,
            &draft.scope_key,
        )?;
        let stop_epoch_db = i64::try_from(ctrl.stop_epoch).unwrap_or(i64::MAX);
        let auth_epoch_db = i64::try_from(ctrl.auth_epoch).unwrap_or(i64::MAX);

        tx.tx
                .execute(
                    "INSERT INTO unified_intake (
                        receipt_id, kind, root_session_id, scope_key, request_key,
                        payload_digest, board_task_id, assignment_id, operation_key,
                        goal_rev, auth_epoch, stop_epoch, priority, status,
                        assigned_slot, session_id, attempt_id, submission_id,
                        lease_until_ms, available_at_ms, attempts, delivery_path,
                        delivery_sha256, error_summary, created_at_ms, updated_at_ms
                     ) VALUES (
                        ?1, ?2, ?3, ?4, ?5,
                        ?6, ?7, ?8, ?9,
                        ?10, ?11, ?12, ?13, ?14,
                        NULL, ?15, NULL, NULL,
                        NULL, ?16, 0, NULL,
                        NULL, NULL, ?17, ?17
                     )",
                    params![
                        draft.receipt_id.as_str(),
                        draft.kind.as_db_str(),
                        &draft.root_session_id,
                        &draft.scope_key,
                        &draft.request_key,
                        &digest_hex,
                        draft.board_task_id.as_ref().map(BoardTaskId::as_str),
                        draft.assignment_id.as_ref().map(AssignmentId::as_str),
                        draft.operation_key.as_ref().map(OperationKey::as_str),
                        goal_rev_db,
                        auth_epoch_db,
                        stop_epoch_db,
                        draft.priority,
                        draft.initial_status.as_db_str(),
                        draft.session_id.as_ref().map(SessionId::as_str),
                        draft.available_at_ms,
                        draft.now_ms,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;

        tx.tx
            .execute(
                "INSERT INTO intake_payloads (receipt_id, body, payload_bytes)
                     VALUES (?1, ?2, ?3)",
                params![
                    draft.receipt_id.as_str(),
                    &draft.payload_body,
                    payload_bytes
                ],
            )
            .map_err(StoreError::from_sqlite)?;

        bump_visible_revision_in_tx(&tx.tx, draft.now_ms)?;

        let inserted = query_intake_by_id(&tx.tx, &draft.receipt_id)?
            .ok_or_else(|| StoreError::IntakeConflict {
                reason: "inserted intake row disappeared".to_owned(),
            })?;
        Ok(AcceptOutcome::Accepted(inserted))
    }

    /// Transitions a `Prepared` receipt to `Queued` if its stop/auth epochs remain valid.
    pub fn promote_prepared_intake(
        &self,
        lease: &HostExecutionLease,
        receipt_id: &ReceiptId,
        now_ms: i64,
    ) -> StoreResult<IntakeRecord> {
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let row =
                query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                    StoreError::IntakeConflict {
                        reason: "receipt not found".to_owned(),
                    }
                })?;
            if row.status != IntakeStatus::Prepared {
                return Err(StoreError::IntakeConflict {
                    reason: format!(
                        "cannot promote receipt from status '{}'",
                        row.status.as_db_str()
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
                    reason:
                        "prepared receipt invalidated by stop or auth epoch"
                            .to_owned(),
                });
            }
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'queued', updated_at_ms = ?1
                     WHERE receipt_id = ?2 AND status = 'prepared'",
                    params![now_ms, receipt_id.as_str()],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Err(StoreError::IntakeConflict {
                    reason: "prepared receipt raced before promotion"
                        .to_owned(),
                });
            }
            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            query_intake_by_id(&tx.tx, receipt_id)?.ok_or_else(|| {
                StoreError::IntakeConflict {
                    reason: "promoted receipt missing".to_owned(),
                }
            })
        })
    }

    /// Reads ready queued items of `kind` using the partial `idx_unified_intake_ready`
    /// index without loading `intake_payloads`.
    pub fn list_ready_intake(
        &self,
        kind: IntakeKind,
        now_ms: i64,
        limit: usize,
    ) -> StoreResult<Vec<IntakeRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let sql = format!(
            "SELECT {INTAKE_COLUMNS}
             FROM unified_intake
             WHERE status = 'queued'
               AND kind = ?1 AND scope_key <> '{LEGACY_SCOPE}'
               AND available_at_ms <= ?2
               AND NOT EXISTS (
                   SELECT 1 FROM session_control_state c
                   WHERE c.root_session_id = unified_intake.root_session_id
                     AND c.scope_key = unified_intake.scope_key
                     AND (unified_intake.stop_epoch < c.stop_epoch
                          OR unified_intake.auth_epoch < c.auth_epoch)
               )
             ORDER BY priority DESC, created_at_ms ASC, receipt_id ASC
             LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql).map_err(StoreError::from_sqlite)?;
        let limit_db = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt
            .query_map(
                params![kind.as_db_str(), now_ms, limit_db],
                read_intake_row,
            )
            .map_err(StoreError::from_sqlite)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(StoreError::from_sqlite)??);
        }
        drop(stmt);
        drop(conn);
        Ok(out)
    }

    /// Loads one intake metadata row by `receipt_id`.
    pub fn get_intake(
        &self,
        receipt_id: &ReceiptId,
    ) -> StoreResult<Option<IntakeRecord>> {
        let conn = self.lock_conn()?;
        query_intake_by_id(&conn, receipt_id)
    }

    /// Loads the external payload body stored in `intake_payloads` for `receipt_id`.
    pub fn get_intake_payload(
        &self,
        receipt_id: &ReceiptId,
    ) -> StoreResult<Option<String>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT body FROM intake_payloads WHERE receipt_id = ?1",
            params![receipt_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)
    }

    /// Conditionally claims one targeted `Queued` receipt without touching or
    /// mutating any skipped/blocked head rows.
    /// Use only the fresh attempt ID returned by a successful claim for subsequent writes.
    pub fn claim_intake(
        &self,
        lease: &HostExecutionLease,
        req: &IntakeClaimRequest,
    ) -> StoreResult<IntakeClaimOutcome> {
        self.claim_checked(lease, req, None, None)
    }

    /// The assignment snapshot and the durable lease must win the same transaction.
    pub fn claim_work_assignment(
        &self,
        lease: &HostExecutionLease,
        scope: &super::RouterTaskScope,
        assignment: &super::RouterAssignment,
        req: &IntakeClaimRequest,
    ) -> StoreResult<IntakeClaimOutcome> {
        self.claim_checked(lease, req, Some((scope, assignment)), None)
    }

    /// Claims a work assignment using a fresh `AttemptId` already fenced in
    /// `receipt_snapshots`, preserving the `dispatch`-time SQL start fence.
    pub fn claim_work_assignment_with_attempt(
        &self,
        lease: &HostExecutionLease,
        scope: &super::RouterTaskScope,
        assignment: &super::RouterAssignment,
        req: &IntakeClaimRequest,
        attempt_id: &AttemptId,
    ) -> StoreResult<IntakeClaimOutcome> {
        self.claim_checked(
            lease,
            req,
            Some((scope, assignment)),
            Some(attempt_id),
        )
    }

    fn claim_checked(
        &self,
        lease: &HostExecutionLease,
        req: &IntakeClaimRequest,
        assignment: Option<(&super::RouterTaskScope, &super::RouterAssignment)>,
        explicit_attempt_id: Option<&AttemptId>,
    ) -> StoreResult<IntakeClaimOutcome> {
        self.with_short_write_tx(|tx| {
            lease.verify_in_tx(&tx.tx, self)?;
            let now_ms = self.intake_now_ms(req.now_ms);
            if req.lease_until_ms <= now_ms {
                return Err(StoreError::InvalidIdentifier {
                    kind: "lease_until_ms",
                    reason:
                        "lease_until_ms must be strictly greater than now_ms"
                            .to_owned(),
                });
            }

            let Some(row) = query_intake_by_id(&tx.tx, &req.receipt_id)? else {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "not_found",
                });
            };
            if row.status != IntakeStatus::Queued && !(assignment.is_some() && row.status==IntakeStatus::Failed) {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "not_queued",
                });
            }
            if let Some((scope, a)) = assignment {
                if let Some(attempt) = explicit_attempt_id
                    && (row.attempt_id.as_ref() == Some(attempt)
                        || a.attempt_id.as_deref() == Some(attempt.as_str()))
                {
                    return Err(StoreError::RouterTaskConflict);
                }
                super::assignments::check_claim(&tx.tx, scope, a, req, &row)?;
            } else if row.assignment_id.is_some()
                || row.scope_key == LEGACY_SCOPE
            {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "assignment_required",
                });
            }
            if row.available_at_ms > now_ms {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "not_due_yet",
                });
            }
            match (row.kind, req.slot) {
                (IntakeKind::UserInput, Some(_)) => {
                    return Err(StoreError::InvalidIdentifier {
                        kind: "WorkSlotId",
                        reason: "user_input receipts cannot occupy a work slot"
                            .to_owned(),
                    });
                }
                (IntakeKind::Work, None) => {
                    return Err(StoreError::InvalidIdentifier {
                        kind: "WorkSlotId",
                        reason: "work receipts require an assigned_slot"
                            .to_owned(),
                    });
                }
                _ => {}
            }

            let ctrl = read_scope_control_in_tx(
                &tx.tx,
                &row.root_session_id,
                &row.scope_key,
            )?;
            if row.stop_epoch < ctrl.stop_epoch {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "stopped_epoch",
                });
            }
            if row.auth_epoch < ctrl.auth_epoch {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "revoked_auth_epoch",
                });
            }

            if let Some(slot) = req.slot {
                let busy: i64 = tx
                    .tx
                    .query_row(
                        "SELECT COUNT(*) FROM unified_intake
                         WHERE kind = 'work'
                           AND status IN ('claimed', 'running')
                           AND assigned_slot = ?1",
                        params![i64::from(slot.as_u8())],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from_sqlite)?;
                if busy > 0 {
                    return Ok(IntakeClaimOutcome::NotClaimable {
                        reason: "slot_busy",
                    });
                }
            }

            let slot_db = req.slot.map(|s| i64::from(s.as_u8()));
            let stop_floor_db =
                i64::try_from(ctrl.stop_epoch).unwrap_or(i64::MAX);
            let auth_floor_db =
                i64::try_from(ctrl.auth_epoch).unwrap_or(i64::MAX);
            let chosen_attempt = explicit_attempt_id
                .cloned()
                .unwrap_or_else(AttemptId::generate);
            let affected = tx
                .tx
                .execute(
                    "UPDATE unified_intake
                     SET status = 'claimed',
                         assigned_slot = ?1,
                         session_id = COALESCE(?2, session_id),
                         attempt_id = ?3,
                         submission_id = COALESCE(?4, submission_id),
                         lease_until_ms = ?5,
                         attempts = attempts + 1,
                         updated_at_ms = ?6
                     WHERE receipt_id = ?7
                       AND (status='queued' OR (status='failed' AND assignment_id IS NOT NULL))
                       AND available_at_ms <= ?6
                       AND stop_epoch >= ?8
                       AND auth_epoch >= ?9",
                    params![
                        slot_db,
                        req.session_id.as_ref().map(SessionId::as_str),
                        chosen_attempt.as_str(),
                        req.submission_id.as_deref(),
                        req.lease_until_ms,
                        now_ms,
                        req.receipt_id.as_str(),
                        stop_floor_db,
                        auth_floor_db,
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected == 0 {
                return Ok(IntakeClaimOutcome::NotClaimable {
                    reason: "claim_raced",
                });
            }

            bump_visible_revision_in_tx(&tx.tx, now_ms)?;
            let updated = query_intake_by_id(&tx.tx, &req.receipt_id)?
                .ok_or_else(|| StoreError::IntakeConflict {
                    reason: "claimed intake row disappeared".to_owned(),
                })?;
            if let Some((_,a))=assignment{
                super::assignments::record_claim(&tx.tx,a,&updated)?;
            }
            Ok(IntakeClaimOutcome::Claimed(Box::new(updated)))
        })
    }
}

fn validate_scope_text(kind: &'static str, value: &str) -> StoreResult<()> {
    if value.is_empty()
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        return Err(StoreError::InvalidIdentifier {
            kind,
            reason: "must be non-empty without control characters or surrounding whitespace"
                .to_owned(),
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct ExpectedAttemptRevision {
    goal_rev: u64,
    auth_epoch: u64,
    stop_epoch: u64,
}

/// Shared in-transaction execution-attempt fence used by `bind_intake_execution`,
/// `renew_intake_lease`, `record_external_op_intent`, and `settle_intake`.
///
/// Enforces active status (`claimed` / `running`), matching `attempt_id`,
/// current scope control epochs (`stop_epoch`, `auth_epoch`), optional exact
/// revision/epoch match, and strict unexpired lease (`lease_until_ms > now_ms`).
fn verify_active_attempt_in_tx(
    tx: &Transaction<'_>,
    receipt_id: &ReceiptId,
    attempt_id: &AttemptId,
    expected_rev: Option<ExpectedAttemptRevision>,
    now_ms: i64,
    action_label: &'static str,
) -> StoreResult<IntakeRecord> {
    let row = query_intake_by_id(tx, receipt_id)?.ok_or_else(|| {
        StoreError::IntakeConflict {
            reason: format!("{action_label} rejected: receipt not found"),
        }
    })?;
    if !matches!(row.status, IntakeStatus::Claimed | IntakeStatus::Running) {
        return Err(StoreError::IntakeConflict {
            reason: format!(
                "{action_label} rejected: receipt status '{}' is not active",
                row.status.as_db_str()
            ),
        });
    }
    if row.attempt_id.as_ref() != Some(attempt_id) {
        return Err(StoreError::IntakeConflict {
            reason: format!("{action_label} rejected: attempt_id mismatch"),
        });
    }
    let ctrl =
        read_scope_control_in_tx(tx, &row.root_session_id, &row.scope_key)?;
    if row.stop_epoch < ctrl.stop_epoch || row.auth_epoch < ctrl.auth_epoch {
        return Err(StoreError::IntakeConflict {
            reason: format!(
                "{action_label} rejected: scope stopped or auth revoked"
            ),
        });
    }
    if let Some(expected) = expected_rev
        && (row.goal_rev != expected.goal_rev
            || row.auth_epoch != expected.auth_epoch
            || row.stop_epoch != expected.stop_epoch)
    {
        return Err(StoreError::IntakeConflict {
            reason: format!(
                "{action_label} rejected: goal_rev or epoch mismatch"
            ),
        });
    }
    if row.lease_until_ms.is_none_or(|until| until <= now_ms) {
        return Err(StoreError::IntakeConflict {
            reason: format!(
                "{action_label} rejected: attempt lease expired or missing (lease_until_ms={:?}, now_ms={now_ms})",
                row.lease_until_ms
            ),
        });
    }
    Ok(row)
}

pub(super) fn bump_visible_revision_in_tx(
    tx: &Transaction<'_>,
    now_ms: i64,
) -> StoreResult<u64> {
    tx.execute(
        "UPDATE runtime_revisions
         SET visible_revision = visible_revision + 1, updated_at_ms = ?1
         WHERE singleton_id = 1",
        params![now_ms],
    )
    .map_err(StoreError::from_sqlite)?;
    let rev: i64 = tx
        .query_row(
            "SELECT visible_revision FROM runtime_revisions WHERE singleton_id = 1",
            [],
            |r| r.get(0),
        )
        .map_err(StoreError::from_sqlite)?;
    Ok(u64::try_from(rev).unwrap_or(0))
}

pub(super) fn read_scope_control_in_tx(
    conn: &rusqlite::Connection,
    root_session_id: &str,
    scope_key: &str,
) -> StoreResult<SessionControlRecord> {
    let raw: Option<(i64, i64, Option<i64>, i64)> = conn
        .query_row(
            "SELECT stop_epoch, auth_epoch, last_stop_at_ms, updated_at_ms
             FROM session_control_state
             WHERE root_session_id = ?1 AND scope_key = ?2",
            params![root_session_id, scope_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;
    Ok(match raw {
        Some((stop_epoch, auth_epoch, last_stop_at_ms, updated_at_ms)) => {
            SessionControlRecord {
                root_session_id: root_session_id.to_owned(),
                scope_key: scope_key.to_owned(),
                stop_epoch: u64::try_from(stop_epoch).unwrap_or(0),
                auth_epoch: u64::try_from(auth_epoch).unwrap_or(1),
                last_stop_at_ms,
                updated_at_ms,
            }
        }
        None => SessionControlRecord {
            root_session_id: root_session_id.to_owned(),
            scope_key: scope_key.to_owned(),
            stop_epoch: 0,
            auth_epoch: 1,
            last_stop_at_ms: None,
            updated_at_ms: 0,
        },
    })
}

fn query_intake_by_id(
    conn: &rusqlite::Connection,
    receipt_id: &ReceiptId,
) -> StoreResult<Option<IntakeRecord>> {
    let sql = format!(
        "SELECT {INTAKE_COLUMNS} FROM unified_intake WHERE receipt_id = ?1"
    );
    conn.query_row(&sql, params![receipt_id.as_str()], read_intake_row)
        .optional()
        .map_err(StoreError::from_sqlite)?
        .transpose()
}

fn query_intake_by_request_key(
    conn: &rusqlite::Connection,
    root_session_id: &str,
    scope_key: &str,
    request_key: &str,
) -> StoreResult<Option<IntakeRecord>> {
    let sql = format!(
        "SELECT {INTAKE_COLUMNS}
         FROM unified_intake
         WHERE root_session_id = ?1 AND scope_key = ?2 AND request_key = ?3"
    );
    conn.query_row(
        &sql,
        params![root_session_id, scope_key, request_key],
        read_intake_row,
    )
    .optional()
    .map_err(StoreError::from_sqlite)?
    .transpose()
}

fn read_intake_row(
    row: &Row<'_>,
) -> rusqlite::Result<StoreResult<IntakeRecord>> {
    let receipt_raw: String = row.get(0)?;
    let kind_raw: String = row.get(1)?;
    let root_session_id: String = row.get(2)?;
    let scope_key: String = row.get(3)?;
    let request_key: String = row.get(4)?;
    let digest_raw: String = row.get(5)?;
    let board_task_raw: Option<String> = row.get(6)?;
    let assignment_raw: Option<String> = row.get(7)?;
    let op_key_raw: Option<String> = row.get(8)?;
    let goal_rev_raw: i64 = row.get(9)?;
    let auth_epoch_raw: i64 = row.get(10)?;
    let stop_epoch_raw: i64 = row.get(11)?;
    let priority: i32 = row.get(12)?;
    let status_raw: String = row.get(13)?;
    let slot_raw: Option<i64> = row.get(14)?;
    let session_raw: Option<String> = row.get(15)?;
    let attempt_raw: Option<String> = row.get(16)?;
    let submission_id: Option<String> = row.get(17)?;
    let lease_until_ms: Option<i64> = row.get(18)?;
    let available_at_ms: i64 = row.get(19)?;
    let attempts_raw: i64 = row.get(20)?;
    let delivery_path: Option<String> = row.get(21)?;
    let delivery_sha_raw: Option<String> = row.get(22)?;
    let error_summary: Option<String> = row.get(23)?;
    let created_at_ms: i64 = row.get(24)?;
    let updated_at_ms: i64 = row.get(25)?;

    let parsed = (|| -> StoreResult<IntakeRecord> {
        let assigned_slot = slot_raw
            .map(|raw| {
                let byte = u8::try_from(raw).map_err(|_| {
                    StoreError::InvalidIdentifier {
                        kind: "WorkSlotId",
                        reason: format!("slot value {raw} out of range"),
                    }
                })?;
                WorkSlotId::new(byte)
            })
            .transpose()?;
        Ok(IntakeRecord {
            receipt_id: ReceiptId::new(receipt_raw)?,
            kind: IntakeKind::from_db_str(&kind_raw)?,
            root_session_id,
            scope_key,
            request_key,
            payload_digest: ContentDigest::from_hex(&digest_raw)?,
            board_task_id: board_task_raw.map(BoardTaskId::new).transpose()?,
            assignment_id: assignment_raw.map(AssignmentId::new).transpose()?,
            operation_key: op_key_raw.map(OperationKey::new).transpose()?,
            goal_rev: u64::try_from(goal_rev_raw).unwrap_or(1),
            auth_epoch: u64::try_from(auth_epoch_raw).unwrap_or(1),
            stop_epoch: u64::try_from(stop_epoch_raw).unwrap_or(0),
            priority,
            status: IntakeStatus::from_db_str(&status_raw)?,
            assigned_slot,
            session_id: session_raw.map(SessionId::new).transpose()?,
            attempt_id: attempt_raw.map(AttemptId::new).transpose()?,
            submission_id,
            lease_until_ms,
            available_at_ms,
            attempts: u32::try_from(attempts_raw).unwrap_or(0),
            delivery_path,
            delivery_sha256: delivery_sha_raw
                .as_deref()
                .map(ContentDigest::from_hex)
                .transpose()?,
            error_summary,
            created_at_ms,
            updated_at_ms,
        })
    })();

    Ok(parsed)
}

#[cfg(test)]
mod disk_full_tests {
    use super::*;
    use crate::{BootId, HostImmutableConfig};

    #[test]
    fn accept_intake_rolls_back_atomically_on_real_connection_sqlite_full() {
        let dir = std::env::temp_dir().join(format!(
            "flowy-pr1-diskfull-{}",
            uuid::Uuid::now_v7().simple()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db = dir.join("runtime.sqlite");
        let store = RuntimeStore::open(
            &db,
            BootId::new("boot-diskfull-unit").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open");
        let (lease, _) = store.acquire_execution_authority().expect("lease");
        let rev_before = store.visible_revision().expect("rev before");

        // Impose tight PRAGMA max_page_count directly on RuntimeStore's own connection.
        {
            let conn = store.lock_conn().expect("lock");
            let pages: i64 = conn
                .query_row("PRAGMA page_count;", [], |r| r.get(0))
                .expect("page_count");
            conn.execute_batch(&format!(
                "PRAGMA max_page_count = {};",
                pages + 1
            ))
            .expect("set max_page_count");
            drop(conn);
        }

        let rid = ReceiptId::new("receipt-diskfull-1").expect("rid");
        let big_body = "X".repeat(256 * 1024);
        let err = store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: rid.clone(),
                    kind: IntakeKind::UserInput,
                    root_session_id: "root-df".to_owned(),
                    scope_key: "scope-df".to_owned(),
                    request_key: "req-df-1".to_owned(),
                    payload_body: big_body,
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    initial_status: IntakeStatus::Queued,
                    session_id: None,
                    available_at_ms: 1_000,
                    now_ms: 1_000,
                },
            )
            .expect_err(
                "accept_intake must fail closed with StoreError::DiskFull",
            );
        assert!(
            matches!(err, StoreError::DiskFull),
            "expected StoreError::DiskFull, got {err:?}"
        );
        assert_eq!(
            store.visible_revision().expect("rev after"),
            rev_before,
            "visible_revision must not advance on rolled-back DiskFull tx"
        );
        assert!(
            store.get_intake(&rid).expect("get intake").is_none(),
            "zero partial intake rows allowed on DiskFull"
        );
        assert!(
            store
                .get_intake_payload(&rid)
                .expect("get payload")
                .is_none(),
            "zero partial intake_payloads rows allowed on DiskFull"
        );

        // Relax page cap -> subsequent accept_intake succeeds cleanly on the same store.
        {
            let conn = store.lock_conn().expect("lock");
            conn.execute_batch("PRAGMA max_page_count = 1073741823;")
                .expect("relax max_page_count");
            drop(conn);
        }
        let ok = store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: rid.clone(),
                    kind: IntakeKind::UserInput,
                    root_session_id: "root-df".to_owned(),
                    scope_key: "scope-df".to_owned(),
                    request_key: "req-df-1".to_owned(),
                    payload_body: "recovered after space freed".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    initial_status: IntakeStatus::Queued,
                    session_id: None,
                    available_at_ms: 2_000,
                    now_ms: 2_000,
                },
            )
            .expect("accept after relaxing max_page_count");
        assert_eq!(ok.record().receipt_id, rid);
        assert!(store.visible_revision().expect("rev ok") > rev_before);

        lease.mark_clean_exit(&store).expect("clean exit");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
