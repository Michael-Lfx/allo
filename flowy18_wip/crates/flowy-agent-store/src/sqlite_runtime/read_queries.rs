//! Read-only query helpers on [`RuntimeStore`] over persisted runtime tables.

use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};

use super::RuntimeStore;
use super::persistence_records::{
    ApprovalTicketRecord, MutationWalEntry, TaskResourceKind, TaskScopeRecord,
    WalIntentState, WorkQueueItem, query_approval_ticket, read_work_queue_row,
};
use crate::ids::{
    ContentDigest, RunId, TaskId, TaskScopeId, TicketId, VolumeFileId, WalSeq,
};
use crate::store_error::{StoreError, StoreResult};
use crate::verdict::{
    NamedCheckOutcome, ReportStaleReason, VerifyReportRecord,
};

/// Read-only joined candidate row (`mutation_wal` + `wal_rollback_pins`) used
/// by [`crate::RollbackExecutor::recover_unmutated_prepared_mutations`].
pub struct PreparedPinCandidate {
    pub task_id: TaskId,
    pub wal_seq: WalSeq,
    pub target_path: String,
    pub before_sha256: Option<ContentDigest>,
    pub volume_file_id: Option<VolumeFileId>,
    pub voucher_sha256: Option<ContentDigest>,
    pub writer_protocol: i64,
    pub is_tail: bool,
    pub has_active_plan: bool,
    pub has_running_work: bool,
}

// Project the public WorkQueueItem DTO from receipts; payloads are fetched only for full item reads.
pub(super) const SELECT_WORK:&str="SELECT u.receipt_id,u.session_id,
    (SELECT scope_id FROM task_scopes s WHERE s.task_id=u.receipt_id ORDER BY created_at_ms LIMIT 1),
    CASE u.status WHEN 'claimed' THEN 'running' WHEN 'prepared' THEN 'queued'
        WHEN 'dead' THEN 'failed' WHEN 'needs_verification' THEN 'failed' ELSE u.status END,
    u.priority,u.assigned_slot,p.body,u.created_at_ms,u.updated_at_ms
    FROM unified_intake u JOIN intake_payloads p USING(receipt_id) WHERE u.kind='work'";

impl RuntimeStore {
    /// Counts currently queued (`status = 'queued'`) items in the Work projection.
    pub fn pending_work_count(&self) -> StoreResult<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM unified_intake WHERE kind='work' AND status IN ('prepared','queued')",
                [],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(count.max(0) as usize)
    }

    /// Fetches a persisted work queue item by [`TaskId`].
    pub fn get_work_item(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Option<WorkQueueItem>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                &format!("{SELECT_WORK} AND u.receipt_id=?1 UNION ALL
                    SELECT task_id,session_id,task_scope_id,status,priority,assigned_slot,payload_json,created_at_ms,updated_at_ms
                    FROM work_queue WHERE task_id=?1 AND NOT EXISTS(SELECT 1 FROM unified_intake WHERE receipt_id=?1)"),
                params![task_id.as_str()],
                read_work_queue_row,
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        row.transpose()
    }

    /// Lists all `work_queue` rows currently in `status = 'running'` ordered by `created_at_ms ASC`.
    pub fn list_running_work_items(&self) -> StoreResult<Vec<WorkQueueItem>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                &format!("{SELECT_WORK} AND u.status IN ('claimed','running') ORDER BY u.created_at_ms ASC"),
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            let parsed =
                read_work_queue_row(row).map_err(StoreError::from_sqlite)??;
            items.push(parsed);
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(items)
    }

    /// Fetches a persisted task scope record by [`TaskScopeId`].
    pub fn get_task_scope(
        &self,
        scope_id: &TaskScopeId,
    ) -> StoreResult<Option<TaskScopeRecord>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 FROM task_scopes WHERE scope_id = ?1",
                params![scope_id.as_str()],
                read_task_scope_tuple,
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);

        row.map(decode_task_scope_tuple).transpose()
    }

    /// Lists all persisted [`TaskScopeRecord`] rows bound to `task_id`.
    pub fn list_task_scopes_for_task(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Vec<TaskScopeRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 FROM task_scopes
                 WHERE task_id = ?1
                 ORDER BY scope_id ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![task_id.as_str()])
            .map_err(StoreError::from_sqlite)?;
        let mut tuples = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            tuples.push(
                read_task_scope_tuple(row).map_err(StoreError::from_sqlite)?,
            );
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        tuples.into_iter().map(decode_task_scope_tuple).collect()
    }

    /// Fetches an approval ticket record by [`TicketId`].
    pub fn get_approval_ticket(
        &self,
        ticket_id: &TicketId,
    ) -> StoreResult<Option<ApprovalTicketRecord>> {
        let conn = self.lock_conn()?;
        let row = query_approval_ticket(&conn, ticket_id)?;
        drop(conn);
        Ok(row)
    }

    /// Lists all mutation WAL entries recorded for `task_id` ordered by `wal_seq ASC`.
    pub fn list_mutation_wal(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Vec<MutationWalEntry>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT task_id, wal_seq, target_path, before_sha256, after_sha256,
                        intent_state, volume_id, file_id_hex, recorded_at_ms
                 FROM mutation_wal WHERE task_id = ?1 ORDER BY wal_seq ASC",
            )
            .map_err(StoreError::from_sqlite)?;

        let mut rows = stmt
            .query(params![task_id.as_str()])
            .map_err(StoreError::from_sqlite)?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            let tid: String = row.get(0).map_err(StoreError::from_sqlite)?;
            let seq: i64 = row.get(1).map_err(StoreError::from_sqlite)?;
            let target_path: String =
                row.get(2).map_err(StoreError::from_sqlite)?;
            let before_hex: Option<String> =
                row.get(3).map_err(StoreError::from_sqlite)?;
            let after_hex: Option<String> =
                row.get(4).map_err(StoreError::from_sqlite)?;
            let intent_raw: String =
                row.get(5).map_err(StoreError::from_sqlite)?;
            let volume_id: Option<i64> =
                row.get(6).map_err(StoreError::from_sqlite)?;
            let file_id_hex: Option<String> =
                row.get(7).map_err(StoreError::from_sqlite)?;
            let recorded_at_ms: i64 =
                row.get(8).map_err(StoreError::from_sqlite)?;

            let volume_file_id = match (volume_id, file_id_hex) {
                (Some(vol), Some(hex)) => {
                    let parsed =
                        u128::from_str_radix(&hex, 16).map_err(|err| {
                            StoreError::InvalidIdentifier {
                                kind: "VolumeFileId",
                                reason: err.to_string(),
                            }
                        })?;
                    Some(VolumeFileId::new(vol.cast_unsigned(), parsed))
                }
                (None, None) => None,
                _ => {
                    return Err(StoreError::InvalidIdentifier {
                        kind: "VolumeFileId",
                        reason:
                            "partial volume_id/file_id_hex pair in mutation_wal"
                                .to_owned(),
                    });
                }
            };

            entries.push(MutationWalEntry {
                task_id: TaskId::new(tid)?,
                wal_seq: WalSeq::new(seq.max(0) as u64),
                target_path,
                before_sha256: before_hex
                    .as_deref()
                    .map(ContentDigest::from_hex)
                    .transpose()?,
                after_sha256: after_hex
                    .as_deref()
                    .map(ContentDigest::from_hex)
                    .transpose()?,
                intent_state: WalIntentState::from_db_str(&intent_raw)?,
                volume_file_id,
                recorded_at_ms,
            });
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(entries)
    }

    /// Lists all `task_id` values in the Work projection owned by `session_id`, newest first.
    pub fn list_task_ids_for_session(
        &self,
        session_id: &str,
    ) -> StoreResult<Vec<TaskId>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT receipt_id FROM unified_intake
                 WHERE kind='work' AND session_id = ?1
                 ORDER BY updated_at_ms DESC, rowid DESC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![session_id])
            .map_err(StoreError::from_sqlite)?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            let raw: String = row.get(0).map_err(StoreError::from_sqlite)?;
            ids.push(TaskId::new(raw)?);
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(ids)
    }

    /// Returns the highest persisted `wal_seq` for `task_id` (or `WalSeq::ZERO`).
    pub fn latest_wal_seq(&self, task_id: &TaskId) -> StoreResult<WalSeq> {
        let conn = self.lock_conn()?;
        let max_existing: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal WHERE task_id = ?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(WalSeq::new(max_existing.max(0) as u64))
    }

    /// Returns the highest `Committed` `wal_seq` for `task_id` (or `WalSeq::ZERO`).
    pub fn latest_committed_wal_seq(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<WalSeq> {
        let conn = self.lock_conn()?;
        let max_committed: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal
                 WHERE task_id = ?1 AND intent_state = 'committed'",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(WalSeq::new(max_committed.max(0) as u64))
    }

    /// Fetches a persisted deterministic verification report by [`RunId`].
    pub fn get_verify_report(
        &self,
        run_id: &RunId,
    ) -> StoreResult<Option<VerifyReportRecord>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT run_id, task_id, artifact_sha256, wal_seq, outcomes_json, stale_reason_json
                 FROM verify_reports WHERE run_id = ?1",
                params![run_id.as_str()],
                read_verify_report_tuple,
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        row.map(decode_verify_report_tuple).transpose()
    }

    /// Lists all persisted [`VerifyReportRecord`] rows for `task_id`, newest first.
    pub fn list_verify_reports_for_task(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Vec<VerifyReportRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT run_id, task_id, artifact_sha256, wal_seq, outcomes_json, stale_reason_json
                 FROM verify_reports
                 WHERE task_id = ?1
                 ORDER BY created_at_ms DESC, wal_seq DESC, rowid DESC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![task_id.as_str()])
            .map_err(StoreError::from_sqlite)?;
        let mut tuples = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            tuples.push(
                read_verify_report_tuple(row)
                    .map_err(StoreError::from_sqlite)?,
            );
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        tuples.into_iter().map(decode_verify_report_tuple).collect()
    }

    /// Fetches the most recently persisted [`VerifyReportRecord`] for `task_id`.
    pub fn latest_verify_report_for_task(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Option<VerifyReportRecord>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT run_id, task_id, artifact_sha256, wal_seq, outcomes_json, stale_reason_json
                 FROM verify_reports
                 WHERE task_id = ?1
                 ORDER BY created_at_ms DESC, wal_seq DESC, rowid DESC
                 LIMIT 1",
                params![task_id.as_str()],
                read_verify_report_tuple,
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        row.map(decode_verify_report_tuple).transpose()
    }

    /// Fetches the newest persisted [`VerifyReportRecord`] across `task_ids`.
    pub fn latest_verify_report_for_tasks(
        &self,
        task_ids: &[TaskId],
    ) -> StoreResult<Option<VerifyReportRecord>> {
        if task_ids.is_empty() {
            return Ok(None);
        }
        let conn = self.lock_conn()?;
        let mut best: Option<(i64, u64, VerifyReportTuple)> = None;
        let mut stmt = conn
            .prepare(
                "SELECT run_id, task_id, artifact_sha256, wal_seq, outcomes_json, stale_reason_json, created_at_ms
                 FROM verify_reports
                 WHERE task_id = ?1
                 ORDER BY created_at_ms DESC, wal_seq DESC, rowid DESC
                 LIMIT 1",
            )
            .map_err(StoreError::from_sqlite)?;
        for task_id in task_ids {
            let row = stmt
                .query_row(params![task_id.as_str()], |r| {
                    Ok((read_verify_report_tuple(r)?, r.get::<_, i64>(6)?))
                })
                .optional()
                .map_err(StoreError::from_sqlite)?;
            if let Some((tuple, created_at_ms)) = row {
                let seq = tuple.3.max(0) as u64;
                let replace =
                    best.as_ref().is_none_or(|(best_ts, best_seq, _)| {
                        (created_at_ms, seq) > (*best_ts, *best_seq)
                    });
                if replace {
                    best = Some((created_at_ms, seq, tuple));
                }
            }
        }
        drop(stmt);
        drop(conn);
        best.map(|(_, _, tuple)| decode_verify_report_tuple(tuple))
            .transpose()
    }

    /// Lists distinct `task_id` values that have an incomplete (`planned` or
    /// `in_progress`) row in `rollback_plans`.
    pub fn list_incomplete_rollback_task_ids(
        &self,
    ) -> StoreResult<Vec<TaskId>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT task_id
                 FROM rollback_plans
                 WHERE state IN ('planned', 'in_progress')
                 ORDER BY updated_at_ms ASC, task_id ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut raw_ids = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            raw_ids.push(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            );
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        raw_ids.into_iter().map(TaskId::new).collect()
    }

    /// Lists distinct local filesystem `root_locator` paths recorded in `task_scopes`.
    pub fn list_fs_task_scope_roots(&self) -> StoreResult<Vec<PathBuf>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT root_locator
                 FROM task_scopes
                 WHERE resource_kind = 'fs' AND trim(root_locator) != ''",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            roots.push(PathBuf::from(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(roots)
    }

    /// Lists distinct `target_path` values present in `mutation_wal`.
    pub fn list_distinct_wal_target_paths(&self) -> StoreResult<Vec<PathBuf>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT target_path
                 FROM mutation_wal
                 WHERE trim(target_path) != ''",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut paths = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            paths.push(PathBuf::from(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(paths)
    }

    /// Lists distinct `cas_root` directory paths persisted in `cas_object_roots`.
    pub fn list_cas_object_root_paths(&self) -> StoreResult<Vec<PathBuf>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT cas_root
                 FROM cas_object_roots
                 WHERE trim(cas_root) != ''
                 ORDER BY cas_root ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            roots.push(PathBuf::from(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(roots)
    }

    /// Lists distinct `cas_root` directory paths persisted in `wal_rollback_pins`.
    pub fn list_wal_rollback_pin_roots(&self) -> StoreResult<Vec<PathBuf>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT cas_root
                 FROM wal_rollback_pins
                 WHERE trim(cas_root) != ''
                 ORDER BY cas_root ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            roots.push(PathBuf::from(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(roots)
    }

    /// Lists distinct `cas_root` directory paths recorded in `wal_rollback_pins`
    /// for a specific `task_id`.
    pub fn list_task_wal_pin_roots(
        &self,
        task_id: &TaskId,
    ) -> StoreResult<Vec<PathBuf>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT cas_root
                 FROM wal_rollback_pins
                 WHERE task_id = ?1 AND trim(cas_root) != ''
                 ORDER BY cas_root ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![task_id.as_str()])
            .map_err(StoreError::from_sqlite)?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            roots.push(PathBuf::from(
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        Ok(roots)
    }

    /// Lists `Prepared` WAL rows for `cas_root_key` (optionally including
    /// unvouchered brand-new file rows when scanning a standard workspace CAS
    /// root), annotated with effective writer protocol, tail, active-plan, and
    /// running-work flags.
    pub(crate) fn list_prepared_pin_candidates_for_root(
        &self,
        cas_root_key: &str,
        include_unvouchered_new_files: bool,
    ) -> StoreResult<Vec<PreparedPinCandidate>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT w.task_id, w.wal_seq, w.target_path, w.before_sha256,
                        w.volume_id, w.file_id_hex, p.sha256,
                        CASE
                            WHEN p.writer_protocol IS NOT NULL
                            THEN MIN(w.writer_protocol, p.writer_protocol)
                            ELSE w.writer_protocol
                        END,
                        CASE WHEN w.wal_seq = (
                            SELECT COALESCE(MAX(w2.wal_seq), 0)
                            FROM mutation_wal w2
                            WHERE w2.task_id = w.task_id
                        ) THEN 1 ELSE 0 END,
                        EXISTS(
                            SELECT 1 FROM rollback_plans rp
                            WHERE rp.task_id = w.task_id
                              AND rp.state IN ('planned', 'in_progress')
                        ),
                        EXISTS(
                            SELECT 1 FROM unified_intake wq
                            WHERE wq.receipt_id=w.task_id AND wq.kind='work'
                              AND wq.status IN ('claimed','running')
                        )
                 FROM mutation_wal w
                 LEFT JOIN wal_rollback_pins p
                   ON p.task_id = w.task_id AND p.wal_seq = w.wal_seq
                 WHERE w.intent_state = 'prepared'
                   AND (
                       p.cas_root = ?1
                       OR (?2 != 0 AND p.cas_root IS NULL AND w.before_sha256 IS NULL)
                   )
                 ORDER BY w.task_id ASC, w.wal_seq ASC",
            )
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![
                cas_root_key,
                i64::from(include_unvouchered_new_files)
            ])
            .map_err(StoreError::from_sqlite)?;
        let mut raw_rows = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            raw_rows.push((
                row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
                row.get::<_, i64>(1).map_err(StoreError::from_sqlite)?,
                row.get::<_, String>(2).map_err(StoreError::from_sqlite)?,
                row.get::<_, Option<String>>(3)
                    .map_err(StoreError::from_sqlite)?,
                row.get::<_, Option<i64>>(4)
                    .map_err(StoreError::from_sqlite)?,
                row.get::<_, Option<String>>(5)
                    .map_err(StoreError::from_sqlite)?,
                row.get::<_, Option<String>>(6)
                    .map_err(StoreError::from_sqlite)?,
                row.get::<_, i64>(7).map_err(StoreError::from_sqlite)?,
                row.get::<_, i64>(8).map_err(StoreError::from_sqlite)?,
                row.get::<_, i64>(9).map_err(StoreError::from_sqlite)?,
                row.get::<_, i64>(10).map_err(StoreError::from_sqlite)?,
            ));
        }
        drop(rows);
        drop(stmt);
        drop(conn);

        let mut out = Vec::with_capacity(raw_rows.len());
        for (
            tid,
            seq,
            target_path,
            before_hex,
            volume_id,
            file_id_hex,
            voucher_hex,
            writer_protocol,
            is_tail_raw,
            has_plan_raw,
            has_running_raw,
        ) in raw_rows
        {
            let volume_file_id = match (volume_id, file_id_hex) {
                (Some(vol), Some(hex)) => {
                    let parsed =
                        u128::from_str_radix(&hex, 16).map_err(|err| {
                            StoreError::InvalidIdentifier {
                                kind: "VolumeFileId",
                                reason: err.to_string(),
                            }
                        })?;
                    Some(VolumeFileId::new(vol.cast_unsigned(), parsed))
                }
                (None, None) => None,
                _ => {
                    return Err(StoreError::InvalidIdentifier {
                        kind: "VolumeFileId",
                        reason:
                            "partial volume_id/file_id_hex pair in mutation_wal"
                                .to_owned(),
                    });
                }
            };
            out.push(PreparedPinCandidate {
                task_id: TaskId::new(tid)?,
                wal_seq: WalSeq::new(seq.max(0) as u64),
                target_path,
                before_sha256: before_hex
                    .as_deref()
                    .map(ContentDigest::from_hex)
                    .transpose()?,
                volume_file_id,
                voucher_sha256: voucher_hex
                    .as_deref()
                    .map(ContentDigest::from_hex)
                    .transpose()?,
                writer_protocol,
                is_tail: is_tail_raw != 0,
                has_active_plan: has_plan_raw != 0,
                has_running_work: has_running_raw != 0,
            });
        }
        Ok(out)
    }
}

type TaskScopeTuple = (String, String, String, String, String, i64);

fn read_task_scope_tuple(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<TaskScopeTuple> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, String>(2)?,
        r.get::<_, String>(3)?,
        r.get::<_, String>(4)?,
        r.get::<_, i64>(5)?,
    ))
}

fn decode_task_scope_tuple(
    (
        scope_id,
        task_id,
        resource_kind,
        root_locator,
        members_json,
        created_at_ms,
    ): TaskScopeTuple,
) -> StoreResult<TaskScopeRecord> {
    Ok(TaskScopeRecord {
        scope_id: TaskScopeId::new(scope_id)?,
        task_id: TaskId::new(task_id)?,
        resource_kind: TaskResourceKind::from_db_str(&resource_kind)?,
        root_locator,
        members_json,
        created_at_ms,
    })
}

type VerifyReportTuple = (String, String, String, i64, String, Option<String>);

fn read_verify_report_tuple(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<VerifyReportTuple> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, String>(2)?,
        r.get::<_, i64>(3)?,
        r.get::<_, String>(4)?,
        r.get::<_, Option<String>>(5)?,
    ))
}

fn decode_verify_report_tuple(
    (run_id, task_id, digest_hex, wal_seq, outcomes_json, stale_reason_json): VerifyReportTuple,
) -> StoreResult<VerifyReportRecord> {
    let outcomes: Vec<NamedCheckOutcome> =
        serde_json::from_str(&outcomes_json)?;
    let stale_reason: Option<ReportStaleReason> = stale_reason_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    Ok(VerifyReportRecord {
        run_id: RunId::new(run_id)?,
        task_id: TaskId::new(task_id)?,
        artifact_sha256: ContentDigest::from_hex(&digest_hex)?,
        wal_seq: WalSeq::new(wal_seq.max(0) as u64),
        outcomes,
        stale_reason,
    })
}
