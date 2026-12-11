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

impl RuntimeStore {
    /// Counts currently queued (`status = 'queued'`) items in `work_queue`.
    pub fn pending_work_count(&self) -> StoreResult<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM work_queue WHERE status = 'queued'",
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
                "SELECT task_id, session_id, task_scope_id, status, priority,
                        assigned_slot, payload_json, created_at_ms, updated_at_ms
                 FROM work_queue WHERE task_id = ?1",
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
                "SELECT task_id, session_id, task_scope_id, status, priority,
                        assigned_slot, payload_json, created_at_ms, updated_at_ms
                 FROM work_queue
                 WHERE status = 'running'
                 ORDER BY created_at_ms ASC",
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
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);

        row.map(
            |(
                scope_id,
                task_id,
                resource_kind,
                root_locator,
                members_json,
                created_at_ms,
            )| {
                Ok(TaskScopeRecord {
                    scope_id: TaskScopeId::new(scope_id)?,
                    task_id: TaskId::new(task_id)?,
                    resource_kind: TaskResourceKind::from_db_str(
                        &resource_kind,
                    )?,
                    root_locator,
                    members_json,
                    created_at_ms,
                })
            },
        )
        .transpose()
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

    /// Lists all `task_id` values in `work_queue` owned by `session_id`, newest first.
    pub fn list_task_ids_for_session(
        &self,
        session_id: &str,
    ) -> StoreResult<Vec<TaskId>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT task_id FROM work_queue
                 WHERE session_id = ?1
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
