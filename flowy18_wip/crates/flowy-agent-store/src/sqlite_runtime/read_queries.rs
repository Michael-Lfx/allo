//! Read-only query helpers on [`RuntimeStore`] over persisted runtime tables.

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
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);

        row.map(
            |(
                run_id,
                task_id,
                digest_hex,
                wal_seq,
                outcomes_json,
                stale_reason_json,
            )| {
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
            },
        )
        .transpose()
    }
}
