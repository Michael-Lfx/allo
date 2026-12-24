//! Boot-time crash recovery of unmutated tail `Prepared` WAL entries.
//!
//! Runs strictly under a caller-held [`WriterExclusiveGuard`] proving no
//! compliant v5 writer is active, verifies file ownership, `VolumeFileId`, and
//! streaming SHA-256 outside `SQLite` write locks, and re-verifies every DB
//! precondition (`writer_protocol >= 5`, `MAX(wal_seq)`, no active rollback
//! plan, no `running` work queue row) inside one atomic short write transaction
//! under `cas_io_lock` before vacating any released local CAS blob post-commit.

use std::path::Path;

use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{OptionalExtension, params};

use crate::cas_store::CasStore;
use crate::ids::{ContentDigest, VolumeFileId};
use crate::local_file_io::{
    current_epoch_ms, ensure_no_reparse_ancestors, is_unsafe_link_metadata,
    probe_regular_file_identity, probe_symlink_metadata, sql_exec,
    stream_hash_regular_file_with_identity, to_db_u64,
};
use crate::rollback_executor::{
    RollbackError, RollbackExecutor, SQL_ABORT_WAL, SQL_ACT, unsettled_wal_seqs,
};
use crate::rollback_quarantine;
use crate::schema::WAL_WRITER_PROTOCOL;
use crate::sqlite_runtime::{
    MutationWalEntry, PreparedPinCandidate, WalIntentState as W,
    WriterExclusiveGuard,
};
use crate::store_error::StoreError;

const SQL_GET_WAL_FOR_RECOVER: &str = "SELECT target_path, before_sha256, intent_state, writer_protocol FROM mutation_wal WHERE task_id = ?1 AND wal_seq = ?2";
const SQL_MAX_WAL_SEQ: &str =
    "SELECT COALESCE(MAX(wal_seq), 0) FROM mutation_wal WHERE task_id = ?1";
const SQL_HAS_RUNNING_WORK: &str = "SELECT 1 FROM unified_intake WHERE kind='work' AND receipt_id = ?1 AND status IN ('claimed','running') LIMIT 1";

/// Structured per-root counters returned by
/// [`RollbackExecutor::recover_unmutated_prepared_mutations`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedRecoveryReport {
    /// Tail `Prepared` entries safely transitioned to `Failed` with exact
    /// single-consumption rollback pin release.
    pub recovered: usize,
    /// Candidates deferred because another compliant writer or recoverer held
    /// `<db>-writer.lock` (populated by host callers when exclusive lock
    /// acquisition returns `WouldBlock`).
    pub skipped_writer_active: usize,
    /// Candidates preserved fail-closed because their voucher lacked v5
    /// writer-lock provenance (`writer_protocol < 5`).
    pub skipped_unproven_protocol: usize,
    /// Candidates preserved fail-closed because they were non-tail
    /// (`wal_seq < MAX(wal_seq)`), had an active rollback plan, or had a
    /// `running` `work_queue` item.
    pub skipped_non_tail_or_busy: usize,
    /// Candidates preserved fail-closed for explicit user rollback because
    /// target bytes or `VolumeFileId` drifted from the pre-write snapshot.
    pub skipped_disk_drifted: usize,
    /// Candidates preserved fail-closed because target was missing, unsafe,
    /// unreadable, outside this workspace boundary, or mismatched its voucher.
    pub skipped_missing_or_unverifiable: usize,
    /// Candidates skipped with zero mutations because DB state changed between
    /// outside-tx verification and inside-tx re-check.
    pub skipped_raced: usize,
    /// Per-candidate unexpected I/O or SQLite errors isolated without aborting
    /// sibling candidates.
    pub errors: usize,
}

enum DiskVerifyOutcome {
    Unmutated,
    Drifted,
    MissingOrUnverifiable,
}

enum RecoverTxOutcome {
    Recovered(Option<String>),
    Raced,
}

impl RollbackExecutor {
    /// Recovers unmutated tail `Prepared` WAL entries owned by this CAS root
    /// after proving no compliant v5 writer is active via `guard`.
    ///
    /// Never overwrites or modifies target files on disk. Preserves fail-closed
    /// any pre-v5/unguarded (`writer_protocol < 5`), non-tail, drifted,
    /// missing, unsafe, or busy candidates.
    pub fn recover_unmutated_prepared_mutations(
        &self,
        guard: &WriterExclusiveGuard,
    ) -> Result<PreparedRecoveryReport, RollbackError> {
        if !self.store().writer_exclusive_belongs(guard) {
            return Err(StoreError::InvalidCapabilityPath {
                reason:
                    "WriterExclusiveGuard does not belong to this RuntimeStore"
                        .to_owned(),
            }
            .into());
        }

        let include_unvouchered_new_files =
            self.cas().workspace_root().is_some();
        let candidates = self.store().list_prepared_pin_candidates_for_root(
            self.cas().cas_root_key(),
            include_unvouchered_new_files,
        )?;
        let mut report = PreparedRecoveryReport::default();

        for cand in candidates {
            match self.recover_single_candidate(&cand) {
                Ok(CandidateOutcome::OtherRoot) => {}
                Ok(CandidateOutcome::Recovered) => report.recovered += 1,
                Ok(CandidateOutcome::UnprovenProtocol) => {
                    report.skipped_unproven_protocol += 1;
                }
                Ok(CandidateOutcome::NonTailOrBusy) => {
                    report.skipped_non_tail_or_busy += 1;
                }
                Ok(CandidateOutcome::DiskDrifted) => {
                    report.skipped_disk_drifted += 1;
                }
                Ok(CandidateOutcome::MissingOrUnverifiable) => {
                    report.skipped_missing_or_unverifiable += 1;
                }
                Ok(CandidateOutcome::Raced) => report.skipped_raced += 1,
                Err(err) => {
                    tracing::warn!(
                        target: "flowy.storage",
                        task_id = %cand.task_id,
                        wal_seq = cand.wal_seq.as_u64(),
                        error = %err,
                        "isolated error while recovering unmutated prepared WAL entry"
                    );
                    report.errors += 1;
                }
            }
        }

        Ok(report)
    }

    fn recover_single_candidate(
        &self,
        cand: &PreparedPinCandidate,
    ) -> Result<CandidateOutcome, RollbackError> {
        let probe_entry = MutationWalEntry {
            task_id: cand.task_id.clone(),
            wal_seq: cand.wal_seq,
            target_path: cand.target_path.clone(),
            before_sha256: cand.before_sha256,
            after_sha256: None,
            intent_state: W::Prepared,
            volume_file_id: cand.volume_file_id,
            recorded_at_ms: 0,
        };

        let is_new_file = match (cand.before_sha256, cand.voucher_sha256) {
            (None, None) => {
                if self.cas().workspace_root().is_none()
                    || self.verify_wal_entry_owned(&probe_entry).is_err()
                    || !self.task_scope_agrees_with_cas(&cand.task_id)?
                {
                    return Ok(CandidateOutcome::OtherRoot);
                }
                true
            }
            (Some(expected_before), Some(voucher_sha)) => {
                if expected_before != voucher_sha {
                    return Ok(CandidateOutcome::MissingOrUnverifiable);
                }
                false
            }
            (Some(_), None) | (None, Some(_)) => {
                return Ok(CandidateOutcome::MissingOrUnverifiable);
            }
        };

        if cand.writer_protocol < i64::from(WAL_WRITER_PROTOCOL) {
            return Ok(CandidateOutcome::UnprovenProtocol);
        }
        if !cand.is_tail || cand.has_active_plan || cand.has_running_work {
            return Ok(CandidateOutcome::NonTailOrBusy);
        }
        let pre_entries = self.store().list_mutation_wal(&cand.task_id)?;
        if rollback_quarantine::find_live_step_journal_for_seqs(
            self.cas().cas_root_path(),
            &cand.task_id,
            unsettled_wal_seqs(&pre_entries),
        )?
        .is_some()
        {
            return Ok(CandidateOutcome::NonTailOrBusy);
        }

        let target = Path::new(&cand.target_path);
        let expected_existing = if is_new_file {
            match verify_disk_absent_for_new_file(target) {
                DiskVerifyOutcome::Unmutated => None,
                DiskVerifyOutcome::Drifted => {
                    return Ok(CandidateOutcome::DiskDrifted);
                }
                DiskVerifyOutcome::MissingOrUnverifiable => {
                    return Ok(CandidateOutcome::MissingOrUnverifiable);
                }
            }
        } else {
            let Some(expected_before) = cand.before_sha256 else {
                return Ok(CandidateOutcome::MissingOrUnverifiable);
            };
            let Some(expected_vid) = cand.volume_file_id else {
                return Ok(CandidateOutcome::MissingOrUnverifiable);
            };
            if !self.task_scope_agrees_with_cas(&cand.task_id)?
                || self.verify_wal_entry_owned(&probe_entry).is_err()
            {
                return Ok(CandidateOutcome::MissingOrUnverifiable);
            }
            match verify_disk_unmutated_with_identity(
                target,
                expected_before,
                expected_vid,
            ) {
                DiskVerifyOutcome::Unmutated => {
                    Some((expected_before, expected_vid))
                }
                DiskVerifyOutcome::Drifted => {
                    return Ok(CandidateOutcome::DiskDrifted);
                }
                DiskVerifyOutcome::MissingOrUnverifiable => {
                    return Ok(CandidateOutcome::MissingOrUnverifiable);
                }
            }
        };

        // Phase 3: hold cas_io_lock across final disk check, atomic SQLite tx,
        // and post-commit local CAS blob vacation.
        let _io_guard = self.store().lock_cas_io()?;
        let locked_entries = self.store().list_mutation_wal(&cand.task_id)?;
        if rollback_quarantine::find_live_step_journal_for_seqs(
            self.cas().cas_root_path(),
            &cand.task_id,
            unsettled_wal_seqs(&locked_entries),
        )?
        .is_some()
        {
            return Ok(CandidateOutcome::NonTailOrBusy);
        }
        let recheck =
            if let Some((expected_before, expected_vid)) = expected_existing {
                verify_disk_unmutated_with_identity(
                    target,
                    expected_before,
                    expected_vid,
                )
            } else {
                verify_disk_absent_for_new_file(target)
            };
        match recheck {
            DiskVerifyOutcome::Unmutated => {}
            DiskVerifyOutcome::Drifted => {
                return Ok(CandidateOutcome::DiskDrifted);
            }
            DiskVerifyOutcome::MissingOrUnverifiable => {
                return Ok(CandidateOutcome::MissingOrUnverifiable);
            }
        }

        let expected_before = expected_existing.map(|(d, _)| d);
        let expected_before_hex = expected_before.map(|d| d.to_hex());
        let seq_db = to_db_u64(cand.wal_seq.as_u64());
        let (failed_str, prep_str) =
            (W::Failed.as_db_str(), W::Prepared.as_db_str());
        let now = current_epoch_ms();
        let min_protocol = i64::from(WAL_WRITER_PROTOCOL);

        let outcome = self.store().with_short_write_tx(|tx| {
            let wal_row: Option<(String, Option<String>, String, i64)> = tx
                .tx
                .query_row(
                    SQL_GET_WAL_FOR_RECOVER,
                    params![cand.task_id.as_str(), seq_db],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(StoreError::from_sqlite)?;
            let Some((cur_target, cur_before, cur_state, cur_proto)) = wal_row
            else {
                return Ok(RecoverTxOutcome::Raced);
            };
            if cur_target != cand.target_path
                || cur_before != expected_before_hex
                || cur_state != prep_str
                || cur_proto < min_protocol
            {
                return Ok(RecoverTxOutcome::Raced);
            }

            let voucher = CasStore::lookup_wal_rollback_pin_with_protocol(
                &tx.tx,
                &cand.task_id,
                cand.wal_seq,
            )?;
            if let Some(ref exp_hex) = expected_before_hex {
                let Some((v_hex, v_root, v_proto)) = voucher else {
                    return Ok(RecoverTxOutcome::Raced);
                };
                if v_hex != *exp_hex
                    || v_root != self.cas().cas_root_key()
                    || v_proto < min_protocol
                {
                    return Ok(RecoverTxOutcome::Raced);
                }
            } else if voucher.is_some() {
                return Ok(RecoverTxOutcome::Raced);
            }

            let max_seq: i64 = tx
                .tx
                .query_row(
                    SQL_MAX_WAL_SEQ,
                    params![cand.task_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(StoreError::from_sqlite)?;
            if max_seq != seq_db {
                return Ok(RecoverTxOutcome::Raced);
            }

            let active_plan: Option<String> = tx
                .tx
                .query_row(SQL_ACT, params![cand.task_id.as_str()], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(StoreError::from_sqlite)?;
            if active_plan.is_some() {
                return Ok(RecoverTxOutcome::Raced);
            }

            let running_work: Option<i64> = tx
                .tx
                .query_row(
                    SQL_HAS_RUNNING_WORK,
                    params![cand.task_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(StoreError::from_sqlite)?;
            if running_work.is_some() {
                return Ok(RecoverTxOutcome::Raced);
            }

            let rows = sql_exec(
                &tx.tx,
                SQL_ABORT_WAL,
                params![failed_str, cand.task_id.as_str(), seq_db, prep_str],
            )?;
            if rows != 1 {
                return Ok(RecoverTxOutcome::Raced);
            }

            let vacate = if expected_before.is_some() {
                self.cas().consume_wal_rollback_pin_in_tx(
                    tx,
                    &cand.task_id,
                    cand.wal_seq,
                    expected_before,
                    now,
                )?
            } else {
                None
            };
            Ok(RecoverTxOutcome::Recovered(vacate))
        })?;

        match outcome {
            RecoverTxOutcome::Recovered(vacate_hex) => {
                if let Some(hex) = vacate_hex {
                    self.cas().vacate_and_remove_local_blob(&hex);
                }
                Ok(CandidateOutcome::Recovered)
            }
            RecoverTxOutcome::Raced => Ok(CandidateOutcome::Raced),
        }
    }
}

enum CandidateOutcome {
    OtherRoot,
    Recovered,
    UnprovenProtocol,
    NonTailOrBusy,
    DiskDrifted,
    MissingOrUnverifiable,
    Raced,
}

fn verify_disk_absent_for_new_file(target: &Path) -> DiskVerifyOutcome {
    if ensure_no_symlink_components(target).is_err()
        || ensure_no_reparse_ancestors(target).is_err()
    {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    }
    match probe_symlink_metadata(target) {
        Ok(None) => DiskVerifyOutcome::Unmutated,
        Ok(Some(_)) => DiskVerifyOutcome::Drifted,
        Err(_) => DiskVerifyOutcome::MissingOrUnverifiable,
    }
}

fn verify_disk_unmutated_with_identity(
    target: &Path,
    expected_before: ContentDigest,
    expected_vid: VolumeFileId,
) -> DiskVerifyOutcome {
    if ensure_no_symlink_components(target).is_err()
        || ensure_no_reparse_ancestors(target).is_err()
    {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    }
    let Ok(Some(meta)) = probe_symlink_metadata(target) else {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    };
    if is_unsafe_link_metadata(target, &meta) || !meta.is_file() {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    }
    let Ok((observed_digest, _, observed_identity)) =
        stream_hash_regular_file_with_identity(target)
    else {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    };
    if observed_digest != expected_before || observed_identity != expected_vid {
        return DiskVerifyOutcome::Drifted;
    }
    if ensure_no_symlink_components(target).is_err()
        || ensure_no_reparse_ancestors(target).is_err()
    {
        return DiskVerifyOutcome::MissingOrUnverifiable;
    }
    match probe_regular_file_identity(target) {
        Ok(Some(after_identity)) if after_identity == observed_identity => {
            DiskVerifyOutcome::Unmutated
        }
        Ok(Some(_)) => DiskVerifyOutcome::Drifted,
        Ok(None) | Err(_) => DiskVerifyOutcome::MissingOrUnverifiable,
    }
}
