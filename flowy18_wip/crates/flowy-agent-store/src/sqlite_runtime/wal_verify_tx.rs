//! Mutation WAL append and verification report persistence inside [`ShortWriteTx`].

use rusqlite::{OptionalExtension, params};

use super::persistence_records::MutationWalEntry;
use super::short_write_tx::ShortWriteTx;
use crate::ids::{RunId, TaskId, WalSeq};
use crate::local_file_io::wal_paths_match;
use crate::store_error::{StoreError, StoreResult};
use crate::verdict::{ReportStaleReason, VerifyReportRecord};

impl ShortWriteTx<'_> {
    /// Returns the highest persisted `wal_seq` for `task_id` (or `WalSeq::ZERO`) inside the active write transaction.
    pub fn latest_wal_seq(&self, task_id: &TaskId) -> StoreResult<WalSeq> {
        let max_existing: i64 = self
            .tx
            .query_row(
                "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal WHERE task_id = ?1",
                params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        Ok(WalSeq::new(max_existing.max(0) as u64))
    }

    /// Appends one strictly monotonic mutation WAL entry and invalidates older fresh verify reports.
    pub fn append_mutation_wal(
        &mut self,
        entry: &MutationWalEntry,
    ) -> StoreResult<WalSeq> {
        self.append_mutation_wal_with_protocol(entry, 4)
    }

    pub(crate) fn append_mutation_wal_with_protocol(
        &self,
        entry: &MutationWalEntry,
        writer_protocol: u32,
    ) -> StoreResult<WalSeq> {
        let current_seq = self.latest_wal_seq(&entry.task_id)?;
        let expected_next = current_seq.next_for_task(&entry.task_id)?;
        let hard_cap = self.config.security().max_wal_entries_per_task();
        if expected_next.as_u64() > hard_cap {
            return Err(StoreError::WalCapReached {
                task_id: entry.task_id.as_str().to_owned(),
                limit: hard_cap,
            });
        }
        if entry.wal_seq != expected_next {
            return Err(StoreError::WalSequenceConflict {
                task_id: entry.task_id.as_str().to_owned(),
                expected_next: expected_next.as_u64(),
                got: entry.wal_seq.as_u64(),
            });
        }

        let before_hex = entry.before_sha256.map(|digest| digest.to_hex());
        let after_hex = entry.after_sha256.map(|digest| digest.to_hex());
        let (volume_id, file_id_hex) = match entry.volume_file_id {
            Some(vid) => (
                Some(vid.volume_id.cast_signed()),
                Some(format!("{:032x}", vid.file_id)),
            ),
            None => (None, None),
        };

        self.tx
            .execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms, writer_protocol
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    entry.task_id.as_str(),
                    i64::try_from(entry.wal_seq.as_u64()).unwrap_or(i64::MAX),
                    &entry.target_path,
                    before_hex.as_deref(),
                    after_hex.as_deref(),
                    entry.intent_state.as_db_str(),
                    volume_id,
                    file_id_hex.as_deref(),
                    entry.recorded_at_ms,
                    i64::from(writer_protocol),
                ],
            )
            .map_err(StoreError::from_sqlite)?;

        if self.config.verification().invalidate_on_post_verify_write() {
            let stale_rows: Vec<(String, i64, Option<String>)> = {
                let mut stmt = self
                    .tx
                    .prepare(
                        "SELECT vr.run_id, vr.wal_seq, COALESCE(vr.target_path, mw.target_path)
                         FROM verify_reports vr
                         LEFT JOIN mutation_wal mw
                           ON mw.task_id = vr.task_id AND mw.wal_seq = vr.wal_seq
                         WHERE vr.task_id = ?1
                           AND vr.stale_reason_json IS NULL
                           AND vr.wal_seq < ?2",
                    )
                    .map_err(StoreError::from_sqlite)?;
                let mut rows = stmt
                    .query(params![
                        entry.task_id.as_str(),
                        i64::try_from(entry.wal_seq.as_u64())
                            .unwrap_or(i64::MAX)
                    ])
                    .map_err(StoreError::from_sqlite)?;
                let mut out = Vec::new();
                while let Some(row) =
                    rows.next().map_err(StoreError::from_sqlite)?
                {
                    out.push((
                        row.get::<_, String>(0)
                            .map_err(StoreError::from_sqlite)?,
                        row.get::<_, i64>(1)
                            .map_err(StoreError::from_sqlite)?,
                        row.get::<_, Option<String>>(2)
                            .map_err(StoreError::from_sqlite)?,
                    ));
                }
                out
            };

            for (run_id, verified_seq, report_target_path) in stale_rows {
                // Scope `SubsequentWalWrite` to the verified artifact's own
                // normalized path so writing an unrelated sibling file (e.g.
                // `summary.md` after `verify_deck("demo_pitch.pptx")`) never
                // falsely invalidates the verified artifact. Unbound reports
                // (`wal_seq == 0`, no matching WAL row) still fail closed.
                let targets_same_file =
                    report_target_path.as_deref().is_none_or(|report_path| {
                        wal_paths_match(report_path, &entry.target_path)
                    });
                if !targets_same_file {
                    continue;
                }
                let reason = ReportStaleReason::SubsequentWalWrite {
                    verified_wal_seq: WalSeq::new(verified_seq.max(0) as u64),
                    current_wal_seq: entry.wal_seq,
                };
                let reason_json = serde_json::to_string(&reason)?;
                self.tx
                    .execute(
                        "UPDATE verify_reports SET stale_reason_json = ?1 WHERE run_id = ?2",
                        params![&reason_json, &run_id],
                    )
                    .map_err(StoreError::from_sqlite)?;
            }
        }

        Ok(entry.wal_seq)
    }

    /// Persists a digest-bound verification report record, closing write-during-verify races.
    ///
    /// Rejects forged future `wal_seq` values above `mutation_wal` and automatically marks
    /// the saved report stale if newer WAL writes already landed before persistence.
    pub fn save_verify_report(
        &mut self,
        report: &VerifyReportRecord,
        now_ms: i64,
    ) -> StoreResult<VerifyReportRecord> {
        self.save_verify_report_for_path(report, None, now_ms)
    }

    /// Persists a verification report scoped to `target_path` (for non-WAL
    /// `wal_seq == 0` artifacts) or to the bound `mutation_wal` row's path
    /// (when `wal_seq > 0`).
    ///
    /// When `wal_seq == 0` and `target_path` is `None`, fails closed against
    /// task-wide WAL writes both at save time and on subsequent WAL appends.
    pub fn save_verify_report_for_path(
        &mut self,
        report: &VerifyReportRecord,
        target_path: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<VerifyReportRecord> {
        let max_existing: i64 = self
            .tx
            .query_row(
                "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal WHERE task_id = ?1",
                params![report.task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(StoreError::from_sqlite)?;
        let current_max = max_existing.max(0) as u64;
        if report.wal_seq.as_u64() > current_max {
            return Err(StoreError::WalSequenceConflict {
                task_id: report.task_id.as_str().to_owned(),
                expected_next: current_max,
                got: report.wal_seq.as_u64(),
            });
        }
        let report_seq_db =
            i64::try_from(report.wal_seq.as_u64()).unwrap_or(i64::MAX);
        let bound_target_path: Option<String> = if report.wal_seq.as_u64() > 0 {
            self.tx
                .query_row(
                    "SELECT target_path FROM mutation_wal
                     WHERE task_id = ?1 AND wal_seq = ?2",
                    params![report.task_id.as_str(), report_seq_db],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::from_sqlite)?
        } else {
            None
        };
        let effective_target_path: Option<String> =
            if report.wal_seq.as_u64() > 0 {
                bound_target_path
            } else {
                target_path
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
            };
        let current_active_max = if let Some(report_path) =
            effective_target_path.as_deref()
        {
            let mut stmt = self
                .tx
                .prepare(
                    "SELECT wal_seq, target_path FROM mutation_wal
                     WHERE task_id = ?1 AND wal_seq > ?2
                       AND intent_state IN ('prepared', 'committed')
                     ORDER BY wal_seq DESC",
                )
                .map_err(StoreError::from_sqlite)?;
            let mut rows = stmt
                .query(params![report.task_id.as_str(), report_seq_db])
                .map_err(StoreError::from_sqlite)?;
            let mut max_for_path = report.wal_seq.as_u64();
            while let Some(row) =
                rows.next().map_err(StoreError::from_sqlite)?
            {
                let seq = row
                    .get::<_, i64>(0)
                    .map_err(StoreError::from_sqlite)?
                    .max(0) as u64;
                let path =
                    row.get::<_, String>(1).map_err(StoreError::from_sqlite)?;
                if wal_paths_match(report_path, &path) {
                    max_for_path = seq;
                    break;
                }
            }
            max_for_path
        } else {
            let max_active: i64 = self
                .tx
                .query_row(
                    "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal
                     WHERE task_id = ?1
                       AND intent_state IN ('prepared', 'committed')",
                    params![report.task_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(StoreError::from_sqlite)?;
            max_active.max(0) as u64
        };

        let mut persisted = report.clone();
        if persisted.stale_reason.is_none()
            && persisted.wal_seq.as_u64() < current_active_max
            && self.config.verification().invalidate_on_post_verify_write()
        {
            persisted.stale_reason =
                Some(ReportStaleReason::SubsequentWalWrite {
                    verified_wal_seq: persisted.wal_seq,
                    current_wal_seq: WalSeq::new(current_active_max),
                });
        }

        let outcomes_json = serde_json::to_string(&persisted.outcomes)?;
        let stale_reason_json = persisted
            .stale_reason
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        self.tx
            .execute(
                "INSERT INTO verify_reports (
                    run_id, task_id, artifact_sha256, wal_seq,
                    outcomes_json, stale_reason_json, created_at_ms, target_path
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    persisted.run_id.as_str(),
                    persisted.task_id.as_str(),
                    persisted.artifact_sha256.to_hex(),
                    i64::try_from(persisted.wal_seq.as_u64())
                        .unwrap_or(i64::MAX),
                    &outcomes_json,
                    stale_reason_json.as_deref(),
                    now_ms,
                    effective_target_path.as_deref(),
                ],
            )
            .map_err(StoreError::from_sqlite)?;
        Ok(persisted)
    }

    /// Explicitly marks an existing fresh verification report stale with `reason`.
    ///
    /// Preserves the first recorded stale reason if the report was already invalidated.
    pub fn mark_verify_report_stale(
        &mut self,
        run_id: &RunId,
        reason: &ReportStaleReason,
    ) -> StoreResult<bool> {
        let reason_json = serde_json::to_string(reason)?;
        let affected = self
            .tx
            .execute(
                "UPDATE verify_reports
                 SET stale_reason_json = ?1
                 WHERE run_id = ?2 AND stale_reason_json IS NULL",
                params![&reason_json, run_id.as_str()],
            )
            .map_err(StoreError::from_sqlite)?;
        Ok(affected > 0)
    }
}
