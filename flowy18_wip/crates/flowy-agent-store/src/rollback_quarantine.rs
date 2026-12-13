//! Crash-resumable quarantine, durable step journal, non-clobbering publish,
//! and independent conflict-copy snapshot helpers for [`crate::rollback_executor`].
//!
//! Protocol invariants:
//! 1. **Pre-detach capability check**: verify non-clobbering `hard_link` support
//!    in the target directory before detaching `target` (never fall back to
//!    overwriting `fs::rename` onto `target`).
//! 2. **Durable recovery journal**: persist `(task_id, wal_seq, target_path,
//!    quarantine_path, conflict_mode, phase)` under `<cas_root>/.rb-journal/`
//!    before `fs::rename(target, &quarantine)`, after publishing an independent
//!    conflict copy (`ConflictCopyPublished`), and after target disk mutation
//!    (`DiskCommitted`), deleting the journal only after Step 5 `SQLite` commit
//!    (or after a verified fail-closed rollback of the quarantine itself).
//! 3. **Independent conflict snapshots**: conflict backup copies are streamed
//!    into a fresh private inode (`.flw.cs.*`), synced, re-hashed on disk, and
//!    published via non-clobbering `hard_link` so edits via peer hard links can
//!    never mutate a preserved backup copy.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::cas_store::CasStore;
use crate::ids::{ContentDigest, TaskId, WalSeq};
#[cfg(unix)]
use crate::local_file_io::sync_dir_if_unix;
use crate::local_file_io::{
    copy_stream_with_sha256, create_private_tmp_file, current_epoch_ms,
    ensure_no_reparse_ancestors, is_unsafe_link_metadata, open_regular_reader,
    probe_symlink_metadata, remove_readonly_file, stream_hash_regular_file,
};
use crate::rollback_executor::{
    ConflictMode, PreservedConflictCopy, RollbackError as E, StepApplyOutcome,
    check_digest, external_err, validate_target_path,
};
use crate::sqlite_runtime::{
    MutationWalEntry, RuntimeStore, WalIntentState as W,
};
use crate::store_error::StoreError;

const JOURNAL_DIR_NAME: &str = ".rb-journal";
const JOURNAL_VERSION: u32 = 1;
const MAX_JOURNAL_BYTES: u64 = 64 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

type RbRes<T> = Result<T, E>;
type Digest = ContentDigest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum PersistedConflictMode {
    FailClosed,
    PreserveCurrentCopy,
}

impl PersistedConflictMode {
    const fn from_mode(mode: ConflictMode) -> Self {
        match mode {
            ConflictMode::FailClosed => Self::FailClosed,
            ConflictMode::PreserveCurrentCopy => Self::PreserveCurrentCopy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum JournalPhase {
    /// Durably persisted BEFORE `fs::rename(target, &quarantine)`.
    Detaching,
    /// Durably persisted AFTER an independent, synced, digest-verified conflict
    /// copy has been published to `preserved_copy_path`.
    ConflictCopyPublished,
    /// Durably persisted AFTER target disk mutation completed (restored target
    /// linked or clean-match delete committed) and BEFORE Step 5 `SQLite` commit.
    DiskCommitted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingRollbackJournal {
    version: u32,
    plan_id: String,
    task_id: String,
    wal_seq: u64,
    target_path: String,
    conflict_mode: PersistedConflictMode,
    before_sha256: Option<String>,
    quarantine_path: String,
    staged_tmp_path: Option<String>,
    conflict_staging_path: Option<String>,
    preserved_copy_path: Option<String>,
    preserved_copy_sha256: Option<String>,
    phase: JournalPhase,
}

struct StepCtx<'a> {
    cas: &'a CasStore,
    entry: &'a MutationWalEntry,
    plan_id: &'a str,
    target: &'a Path,
    trusted_after: Option<Digest>,
    conflict_mode: ConflictMode,
}

/// Applies one WAL rollback step with crash-resumable quarantine journaling,
/// non-clobbering publish, and independent conflict-copy snapshots.
pub fn apply_wal_step(
    cas: &CasStore,
    entry: &MutationWalEntry,
    plan_id: &str,
    target: &Path,
    conflict_mode: ConflictMode,
) -> RbRes<StepApplyOutcome> {
    validate_target_path(target)?;
    let trusted_after = match entry.intent_state {
        W::RolledBack => return Ok(StepApplyOutcome::no_op()),
        W::Failed => {
            if has_step_journal(
                cas.cas_root_path(),
                &entry.task_id,
                entry.wal_seq,
            )? {
                return Err(StoreError::CasIntegrityFailed {
                    digest: entry
                        .before_sha256
                        .map_or_else(|| "none".to_owned(), |d| d.to_hex()),
                    reason: format!(
                        "unexpected pending rollback journal for Failed WAL ({}, seq {})",
                        entry.task_id.as_str(),
                        entry.wal_seq.as_u64()
                    ),
                }
                .into());
            }
            return verify_failed_wal_step(entry, target, conflict_mode);
        }
        // Only the writer's own explicit `after_sha256` is trusted; never
        // infer an earlier entry's output from any subsequent WAL entry's
        // `before_sha256` (an external human edit may have intervened).
        W::Committed | W::Prepared => entry.after_sha256,
    };

    if let Some(journal) =
        load_step_journal(cas.cas_root_path(), entry, target)?
    {
        return resume_from_journal(
            cas,
            entry,
            plan_id,
            target,
            trusted_after,
            conflict_mode,
            journal,
        );
    }

    let ctx = StepCtx {
        cas,
        entry,
        plan_id,
        target,
        trusted_after,
        conflict_mode,
    };
    apply_wal_step_fresh(&ctx)
}

/// Returns `true` if a step journal currently exists for `(task_id, wal_seq)`
/// after validating that `<cas_root>/.rb-journal` is not a symlink/reparse dir.
pub fn has_step_journal(
    cas_root: &Path,
    task_id: &TaskId,
    wal_seq: WalSeq,
) -> RbRes<bool> {
    if !validate_journal_dir_if_present(cas_root)? {
        return Ok(false);
    }
    let path = journal_path(cas_root, task_id, wal_seq);
    Ok(probe_symlink_metadata(&path)?.is_some())
}

/// Returns the first live step journal `wal_seq` among `unsettled_seqs` for
/// `task_id` under `<cas_root>/.rb-journal/`, validating directory safety first.
/// Callers MUST pass only non-`RolledBack` WAL sequences so a residual journal
/// from a crash between Step 5 commit and `remove_step_journal` never bricks
/// later mutations on the same task.
pub fn find_live_step_journal_for_seqs(
    cas_root: &Path,
    task_id: &TaskId,
    unsettled_seqs: impl IntoIterator<Item = WalSeq>,
) -> RbRes<Option<WalSeq>> {
    if !validate_journal_dir_if_present(cas_root)? {
        return Ok(None);
    }
    for seq in unsettled_seqs {
        let path = journal_path(cas_root, task_id, seq);
        if probe_symlink_metadata(&path)?.is_some() {
            return Ok(Some(seq));
        }
    }
    Ok(None)
}

/// Removes the durable step journal after Step 5 `SQLite` commit succeeds.
pub fn remove_step_journal(cas_root: &Path, task_id: &TaskId, wal_seq: WalSeq) {
    if !matches!(validate_journal_dir_if_present(cas_root), Ok(true)) {
        return;
    }
    let path = journal_path(cas_root, task_id, wal_seq);
    let _ = remove_readonly_file(&path);
    #[cfg(unix)]
    let _ = sync_parent_dir(&path);
    let _ = fs::remove_dir(journal_dir(cas_root));
}

/// Prunes any residual step journals whose `(task_id, wal_seq)` row is already
/// `RolledBack` in `SQLite` (handling crashes strictly between Step 5 commit
/// and `remove_step_journal`). Must be called under `lock_cas_io()`. Never
/// guesses ownership or touches unsettled rows.
pub fn prune_completed_step_journals(cas_root: &Path, store: &RuntimeStore) {
    if !matches!(validate_journal_dir_if_present(cas_root), Ok(true)) {
        return;
    }
    let dir = journal_dir(cas_root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(Some(jmeta)) = probe_symlink_metadata(&path) else {
            continue;
        };
        if is_unsafe_link_metadata(&path, &jmeta) || !jmeta.is_file() {
            continue;
        }
        let Ok(record) = read_journal_file(&path) else {
            continue;
        };
        if record.version != JOURNAL_VERSION {
            continue;
        }
        let Ok(tid) = TaskId::new(record.task_id.clone()) else {
            continue;
        };
        if path != journal_path(cas_root, &tid, WalSeq::new(record.wal_seq)) {
            continue;
        }
        let Ok(wal_entries) = store.list_mutation_wal(&tid) else {
            continue;
        };
        let is_rolled_back = wal_entries.iter().any(|w| {
            w.wal_seq.as_u64() == record.wal_seq
                && w.intent_state == W::RolledBack
                && w.target_path == record.target_path
        });
        if !is_rolled_back {
            continue;
        }
        let target = Path::new(&record.target_path);
        cleanup_validated_private_path(
            Path::new(&record.quarantine_path),
            target,
            ".flw.q.",
        );
        if let Some(ref p) = record.staged_tmp_path {
            cleanup_validated_private_path(Path::new(p), target, ".flw.rb.");
        }
        if let Some(ref p) = record.conflict_staging_path {
            cleanup_validated_private_path(Path::new(p), target, ".flw.cs.");
        }
        let _ = remove_readonly_file(&path);
    }
    #[cfg(unix)]
    let _ = sync_dir_if_unix(&dir);
    let _ = fs::remove_dir(&dir);
}

fn apply_wal_step_fresh(ctx: &StepCtx<'_>) -> RbRes<StepApplyOutcome> {
    if let Some(before) = ctx.entry.before_sha256 {
        apply_restore_fresh(ctx, before)
    } else {
        apply_delete_fresh(ctx)
    }
}

fn apply_restore_fresh(
    ctx: &StepCtx<'_>,
    before: Digest,
) -> RbRes<StepApplyOutcome> {
    // Phase 1: fast read-only pre-check to reject obvious conflicts or
    // idempotent already-restored targets before streaming CAS bytes.
    match probe_symlink_metadata(ctx.target)? {
        Some(meta) => {
            if is_unsafe_link_metadata(ctx.target, &meta) || !meta.is_file() {
                return Err(E::UnsafeTargetPath(
                    ctx.target.to_path_buf(),
                    "target is not a safe regular file".to_owned(),
                ));
            }
            let (pre_obs, _) = stream_hash_regular_file(ctx.target)?;
            if pre_obs == before {
                return Ok(StepApplyOutcome::no_op());
            }
            if ctx.conflict_mode == ConflictMode::FailClosed
                && let Some(err) = classify_observed_conflict(
                    ctx.entry,
                    ctx.target,
                    ctx.trusted_after,
                    pre_obs,
                )
            {
                return Err(err);
            }
        }
        None => {
            if ctx.conflict_mode == ConflictMode::FailClosed {
                return Err(absent_conflict_err(
                    ctx.entry,
                    ctx.target,
                    ctx.trusted_after,
                ));
            }
        }
    }

    let parent = target_parent(ctx.target)?;
    ensure_no_symlink_components(parent)?;
    fs::create_dir_all(parent)?;
    // Fail closed BEFORE staging or detaching `target` if the underlying
    // filesystem cannot provide non-clobbering `hard_link`.
    ensure_dir_supports_hard_link(parent)?;

    // Phase 2: stage verified CAS bytes to a private same-dir temp file
    // while `target` remains untouched.
    let tmp = stage_cas_restore_tmp(ctx.cas, before, ctx.target)?;

    let mut journal_written = false;
    let res = (|| -> RbRes<StepApplyOutcome> {
        validate_target_path(ctx.target)?;
        if let Some(meta) = probe_symlink_metadata(ctx.target)?
            && (is_unsafe_link_metadata(ctx.target, &meta) || !meta.is_file())
        {
            return Err(E::UnsafeTargetPath(
                ctx.target.to_path_buf(),
                "target is not a safe regular file".to_owned(),
            ));
        }
        let quarantine = allocate_quarantine_path(parent)?;
        let mut journal = new_detaching_journal(ctx, &quarantine, Some(&tmp));
        write_step_journal(ctx.cas.cas_root_path(), &journal)?;
        journal_written = true;

        match fs::rename(ctx.target, &quarantine) {
            Ok(()) => finish_quarantined_restore(
                ctx,
                before,
                &mut journal,
                Some(tmp.clone()),
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if ctx.conflict_mode == ConflictMode::FailClosed {
                    let _ = remove_readonly_file(&tmp);
                    remove_step_journal(
                        ctx.cas.cas_root_path(),
                        &ctx.entry.task_id,
                        ctx.entry.wal_seq,
                    );
                    Err(absent_conflict_err(
                        ctx.entry,
                        ctx.target,
                        ctx.trusted_after,
                    ))
                } else {
                    commit_staged_tmp_to_absent_target(ctx, &mut journal, &tmp)
                }
            }
            Err(err) => {
                let _ = remove_readonly_file(&tmp);
                remove_step_journal(
                    ctx.cas.cas_root_path(),
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                Err(E::Io(err))
            }
        }
    })();
    if res.is_err() && !journal_written {
        let _ = remove_readonly_file(&tmp);
    }
    res
}

fn apply_delete_fresh(ctx: &StepCtx<'_>) -> RbRes<StepApplyOutcome> {
    let Some(meta) = probe_symlink_metadata(ctx.target)? else {
        return Ok(StepApplyOutcome::no_op());
    };
    if is_unsafe_link_metadata(ctx.target, &meta) || !meta.is_file() {
        return Err(E::UnsafeTargetPath(
            ctx.target.to_path_buf(),
            "target is not a safe regular file".to_owned(),
        ));
    }
    // Phase 1 read-only pre-check: reject already-modified or unverified
    // `FailClosed` targets without detaching `target` into a quarantine file.
    if ctx.conflict_mode == ConflictMode::FailClosed {
        let (pre_obs, _) = stream_hash_regular_file(ctx.target)?;
        if let Some(err) = classify_observed_conflict(
            ctx.entry,
            ctx.target,
            ctx.trusted_after,
            pre_obs,
        ) {
            return Err(err);
        }
    }
    let parent = target_parent(ctx.target)?;
    ensure_no_symlink_components(parent)?;
    // Verify non-clobbering `hard_link` support BEFORE moving `target` so
    // fail-closed compensation and conflict-copy publishing never fall back to
    // overwriting `fs::rename`.
    ensure_dir_supports_hard_link(parent)?;

    let quarantine = allocate_quarantine_path(parent)?;
    let mut journal = new_detaching_journal(ctx, &quarantine, None);
    write_step_journal(ctx.cas.cas_root_path(), &journal)?;

    match fs::rename(ctx.target, &quarantine) {
        Ok(()) => finish_quarantined_delete(ctx, &mut journal),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            remove_step_journal(
                ctx.cas.cas_root_path(),
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Ok(StepApplyOutcome::no_op())
        }
        Err(err) => {
            remove_step_journal(
                ctx.cas.cas_root_path(),
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(E::Io(err))
        }
    }
}

fn resume_from_journal(
    cas: &CasStore,
    entry: &MutationWalEntry,
    plan_id: &str,
    target: &Path,
    trusted_after: Option<Digest>,
    caller_mode: ConflictMode,
    mut journal: PendingRollbackJournal,
) -> RbRes<StepApplyOutcome> {
    let effective_mode = if matches!(
        journal.conflict_mode,
        PersistedConflictMode::PreserveCurrentCopy
    ) || caller_mode
        == ConflictMode::PreserveCurrentCopy
    {
        ConflictMode::PreserveCurrentCopy
    } else {
        ConflictMode::FailClosed
    };

    // Clean up any half-written staging files from the crashed process before
    // continuing recovery; never trust an unverified `.flw.rb.*` or `.flw.cs.*`.
    let cleaned_tmp = journal.staged_tmp_path.take().is_some_and(|tmp_str| {
        let _ = remove_readonly_file(Path::new(&tmp_str));
        true
    });
    let cleaned_cs =
        journal.conflict_staging_path.take().is_some_and(|cs_str| {
            let _ = remove_readonly_file(Path::new(&cs_str));
            true
        });
    let updated_meta = journal.plan_id != plan_id
        || journal.conflict_mode
            != PersistedConflictMode::from_mode(effective_mode);
    if updated_meta {
        plan_id.clone_into(&mut journal.plan_id);
        journal.conflict_mode =
            PersistedConflictMode::from_mode(effective_mode);
    }
    if cleaned_tmp || cleaned_cs || updated_meta {
        write_step_journal(cas.cas_root_path(), &journal)?;
    }

    let ctx = StepCtx {
        cas,
        entry,
        plan_id,
        target,
        trusted_after,
        conflict_mode: effective_mode,
    };
    let quarantine = PathBuf::from(&journal.quarantine_path);

    match journal.phase {
        JournalPhase::DiskCommitted => {
            let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
            let preserved_copy =
                reconstruct_preserved_copy(entry.wal_seq, target, &journal)?;
            Ok(StepApplyOutcome {
                disk_mutated: false,
                preserved_copy,
            })
        }
        JournalPhase::ConflictCopyPublished => {
            let copy = verify_or_repair_published_conflict_copy(
                &ctx,
                &mut journal,
                &quarantine,
            )?;
            if effective_mode == ConflictMode::FailClosed {
                // `FailClosed` compensation published a safety-net conflict copy
                // and crashed before clearing the journal; never convert a
                // `FailClosed` rejection into a completed rollback on restart.
                let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
                remove_step_journal(
                    cas.cas_root_path(),
                    &entry.task_id,
                    entry.wal_seq,
                );
                return Err(classify_observed_conflict(
                    entry,
                    target,
                    trusted_after,
                    copy.observed_sha256,
                )
                .unwrap_or_else(|| {
                    external_err(
                        target,
                        trusted_after,
                        &copy.observed_sha256.to_hex(),
                    )
                }));
            }
            finish_after_conflict_copy_published(
                &ctx,
                &mut journal,
                &quarantine,
                copy,
                None,
            )
        }
        JournalPhase::Detaching => {
            if probe_symlink_metadata(&quarantine)?.is_none() {
                // Crash occurred strictly BEFORE `fs::rename(target, &quarantine)`.
                remove_step_journal(
                    cas.cas_root_path(),
                    &entry.task_id,
                    entry.wal_seq,
                );
                return apply_wal_step_fresh(&ctx);
            }
            if let Some(before) = entry.before_sha256 {
                // Check if restored `target` ALREADY landed right before crash
                // (strictly between `hard_link(tmp, target)` and `DiskCommitted`).
                if let Some(outcome) = try_finish_already_restored_on_resume(
                    &ctx,
                    before,
                    &mut journal,
                    &quarantine,
                )? {
                    return Ok(outcome);
                }
                finish_quarantined_restore(&ctx, before, &mut journal, None)
            } else {
                finish_quarantined_delete(&ctx, &mut journal)
            }
        }
    }
}

fn try_finish_already_restored_on_resume(
    ctx: &StepCtx<'_>,
    before: Digest,
    journal: &mut PendingRollbackJournal,
    quarantine: &Path,
) -> RbRes<Option<StepApplyOutcome>> {
    let Some(tmeta) = probe_symlink_metadata(ctx.target)? else {
        return Ok(None);
    };
    if is_unsafe_link_metadata(ctx.target, &tmeta) || !tmeta.is_file() {
        return Ok(None);
    }
    let (t_obs, _) = stream_hash_regular_file(ctx.target)?;
    if t_obs != before {
        return Ok(None);
    }
    let q_obs = hash_quarantined_regular_file(quarantine, ctx.target)?;
    if q_obs == before
        || classify_observed_conflict(
            ctx.entry,
            ctx.target,
            ctx.trusted_after,
            q_obs,
        )
        .is_none()
    {
        #[cfg(unix)]
        sync_parent_dir(ctx.target)?;
        journal.phase = JournalPhase::DiskCommitted;
        write_step_journal(ctx.cas.cas_root_path(), journal)?;
        let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
        #[cfg(unix)]
        let _ = sync_parent_dir(ctx.target);
        return Ok(Some(StepApplyOutcome {
            disk_mutated: false,
            preserved_copy: None,
        }));
    }
    // `target` already holds `before`, yet `quarantine` holds unverified or
    // modified user bytes: preserve an independent conflict copy before
    // removing `quarantine` so user bytes are never dropped.
    let copy = create_independent_conflict_copy(
        ctx.cas.cas_root_path(),
        journal,
        ctx.entry.wal_seq,
        ctx.target,
        quarantine,
        q_obs,
    )?;
    if ctx.conflict_mode == ConflictMode::PreserveCurrentCopy {
        #[cfg(unix)]
        sync_parent_dir(ctx.target)?;
        journal.phase = JournalPhase::DiskCommitted;
        write_step_journal(ctx.cas.cas_root_path(), journal)?;
        let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
        #[cfg(unix)]
        let _ = sync_parent_dir(ctx.target);
        return Ok(Some(StepApplyOutcome {
            disk_mutated: false,
            preserved_copy: Some(copy),
        }));
    }
    let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
    remove_step_journal(
        ctx.cas.cas_root_path(),
        &ctx.entry.task_id,
        ctx.entry.wal_seq,
    );
    Err(classify_observed_conflict(
        ctx.entry,
        ctx.target,
        ctx.trusted_after,
        q_obs,
    )
    .unwrap_or_else(|| {
        external_err(ctx.target, ctx.trusted_after, &q_obs.to_hex())
    }))
}

fn finish_quarantined_restore(
    ctx: &StepCtx<'_>,
    before: Digest,
    journal: &mut PendingRollbackJournal,
    mut pre_staged_tmp: Option<PathBuf>,
) -> RbRes<StepApplyOutcome> {
    let quarantine = PathBuf::from(&journal.quarantine_path);
    let cas_root = ctx.cas.cas_root_path();
    let cleanup_tmp = |tmp_opt: &mut Option<PathBuf>| {
        if let Some(tmp) = tmp_opt.take() {
            let _ = remove_readonly_file(&tmp);
        }
    };

    let obs = match hash_quarantined_regular_file(&quarantine, ctx.target) {
        Ok(obs) => obs,
        Err(err) => {
            cleanup_tmp(&mut pre_staged_tmp);
            if restore_quarantine_after_probe_err(&quarantine, ctx.target) {
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                return Err(err);
            }
            return Err(enrich_unrestored_quarantine_err(err, &quarantine));
        }
    };

    if obs == before {
        cleanup_tmp(&mut pre_staged_tmp);
        return match restore_quarantine_strict(&quarantine, ctx.target) {
            Ok(()) => {
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                Ok(StepApplyOutcome::no_op())
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                Err(external_err(
                    ctx.target,
                    ctx.trusted_after,
                    "<concurrent-write>",
                ))
            }
            Err(err) => Err(E::Io(io::Error::new(
                err.kind(),
                format!(
                    "{err} (quarantined original preserved at '{}')",
                    quarantine.display()
                ),
            ))),
        };
    }

    if let Some(conflict_err) = classify_observed_conflict(
        ctx.entry,
        ctx.target,
        ctx.trusted_after,
        obs,
    ) {
        return match ctx.conflict_mode {
            ConflictMode::FailClosed => {
                cleanup_tmp(&mut pre_staged_tmp);
                handle_fail_closed_quarantine_conflict(
                    ctx,
                    journal,
                    &quarantine,
                    obs,
                    conflict_err,
                )
            }
            ConflictMode::PreserveCurrentCopy => {
                let copy = match create_independent_conflict_copy(
                    cas_root,
                    journal,
                    ctx.entry.wal_seq,
                    ctx.target,
                    &quarantine,
                    obs,
                ) {
                    Ok(copy) => copy,
                    Err(err) => {
                        cleanup_tmp(&mut pre_staged_tmp);
                        if restore_quarantine_strict(&quarantine, ctx.target)
                            .is_ok()
                        {
                            remove_step_journal(
                                cas_root,
                                &ctx.entry.task_id,
                                ctx.entry.wal_seq,
                            );
                            return Err(err);
                        }
                        return Err(enrich_unrestored_quarantine_err(
                            err,
                            &quarantine,
                        ));
                    }
                };
                finish_after_conflict_copy_published(
                    ctx,
                    journal,
                    &quarantine,
                    copy,
                    pre_staged_tmp,
                )
            }
        };
    }

    // Clean match (`obs == trusted_after`): place verified CAS pre-image via
    // non-clobbering `hard_link`.
    let tmp = if let Some(tmp) = pre_staged_tmp.take() {
        tmp
    } else {
        let parent = target_parent(ctx.target)?;
        ensure_dir_supports_hard_link(parent)?;
        let tmp = stage_cas_restore_tmp(ctx.cas, before, ctx.target)?;
        journal.staged_tmp_path = Some(tmp.to_string_lossy().into_owned());
        if let Err(err) = write_step_journal(cas_root, journal) {
            let _ = remove_readonly_file(&tmp);
            journal.staged_tmp_path = None;
            return Err(err);
        }
        tmp
    };
    match hard_link_non_clobbering(&tmp, ctx.target) {
        Ok(()) => {
            // Unlink the private staging link immediately so no dangling peer
            // hard link remains if journal persistence fails before Step 5.
            let _ = remove_readonly_file(&tmp);
            journal.staged_tmp_path = None;
            #[cfg(unix)]
            sync_parent_dir(ctx.target)?;
            journal.phase = JournalPhase::DiskCommitted;
            write_step_journal(cas_root, journal)?;
            let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
            #[cfg(unix)]
            let _ = sync_parent_dir(ctx.target);
            Ok(StepApplyOutcome {
                disk_mutated: true,
                preserved_copy: None,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = remove_readonly_file(&tmp);
            let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(external_err(
                ctx.target,
                ctx.trusted_after,
                "<concurrent-write>",
            ))
        }
        Err(err) => {
            let _ = remove_readonly_file(&tmp);
            if restore_quarantine_strict(&quarantine, ctx.target).is_ok() {
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                return Err(E::Io(err));
            }
            Err(E::Io(io::Error::new(
                err.kind(),
                format!(
                    "{err} (quarantined original preserved at '{}')",
                    quarantine.display()
                ),
            )))
        }
    }
}

fn finish_after_conflict_copy_published(
    ctx: &StepCtx<'_>,
    journal: &mut PendingRollbackJournal,
    quarantine: &Path,
    copy: PreservedConflictCopy,
    mut pre_staged_tmp: Option<PathBuf>,
) -> RbRes<StepApplyOutcome> {
    let cas_root = ctx.cas.cas_root_path();
    let Some(before) = ctx.entry.before_sha256 else {
        if let Some(tmp) = pre_staged_tmp.take() {
            let _ = remove_readonly_file(&tmp);
        }
        if probe_symlink_metadata(ctx.target)?.is_some() {
            let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            return Err(external_err(
                ctx.target,
                ctx.trusted_after,
                "<concurrent-write>",
            ));
        }
        #[cfg(unix)]
        sync_parent_dir(ctx.target)?;
        journal.phase = JournalPhase::DiskCommitted;
        write_step_journal(cas_root, journal)?;
        let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
        #[cfg(unix)]
        let _ = sync_parent_dir(ctx.target);
        return Ok(StepApplyOutcome {
            disk_mutated: true,
            preserved_copy: Some(copy),
        });
    };

    // On resume after `ConflictCopyPublished`, `target` may already have been
    // restored or concurrently recreated by an external writer.
    if let Some(tmeta) = probe_symlink_metadata(ctx.target)? {
        if let Some(tmp) = pre_staged_tmp.take() {
            let _ = remove_readonly_file(&tmp);
        }
        if !is_unsafe_link_metadata(ctx.target, &tmeta)
            && tmeta.is_file()
            && stream_hash_regular_file(ctx.target)
                .is_ok_and(|(obs, _)| obs == before)
        {
            #[cfg(unix)]
            sync_parent_dir(ctx.target)?;
            journal.phase = JournalPhase::DiskCommitted;
            write_step_journal(cas_root, journal)?;
            let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
            #[cfg(unix)]
            let _ = sync_parent_dir(ctx.target);
            return Ok(StepApplyOutcome {
                disk_mutated: false,
                preserved_copy: Some(copy),
            });
        }
        let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
        remove_step_journal(cas_root, &ctx.entry.task_id, ctx.entry.wal_seq);
        return Err(external_err(
            ctx.target,
            ctx.trusted_after,
            "<concurrent-write>",
        ));
    }

    let tmp = if let Some(tmp) = pre_staged_tmp.take() {
        tmp
    } else {
        let parent = target_parent(ctx.target)?;
        ensure_dir_supports_hard_link(parent)?;
        let tmp = stage_cas_restore_tmp(ctx.cas, before, ctx.target)?;
        journal.staged_tmp_path = Some(tmp.to_string_lossy().into_owned());
        if let Err(err) = write_step_journal(cas_root, journal) {
            let _ = remove_readonly_file(&tmp);
            journal.staged_tmp_path = None;
            return Err(err);
        }
        tmp
    };

    match hard_link_non_clobbering(&tmp, ctx.target) {
        Ok(()) => {
            let _ = remove_readonly_file(&tmp);
            journal.staged_tmp_path = None;
            #[cfg(unix)]
            sync_parent_dir(ctx.target)?;
            journal.phase = JournalPhase::DiskCommitted;
            write_step_journal(cas_root, journal)?;
            let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
            #[cfg(unix)]
            let _ = sync_parent_dir(ctx.target);
            Ok(StepApplyOutcome {
                disk_mutated: true,
                preserved_copy: Some(copy),
            })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = remove_readonly_file(&tmp);
            let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(external_err(
                ctx.target,
                ctx.trusted_after,
                "<concurrent-write>",
            ))
        }
        Err(err) => {
            let _ = remove_readonly_file(&tmp);
            // Keep journal at `ConflictCopyPublished` (and `copy` intact on
            // disk) so a subsequent retry can finish restoring `target`.
            Err(E::Io(io::Error::new(
                err.kind(),
                format!(
                    "{err} (conflict backup preserved at '{}')",
                    copy.copy_path.display()
                ),
            )))
        }
    }
}

fn finish_quarantined_delete(
    ctx: &StepCtx<'_>,
    journal: &mut PendingRollbackJournal,
) -> RbRes<StepApplyOutcome> {
    let quarantine = PathBuf::from(&journal.quarantine_path);
    let cas_root = ctx.cas.cas_root_path();

    let obs = match hash_quarantined_regular_file(&quarantine, ctx.target) {
        Ok(obs) => obs,
        Err(err) => {
            if restore_quarantine_after_probe_err(&quarantine, ctx.target) {
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                return Err(err);
            }
            return Err(enrich_unrestored_quarantine_err(err, &quarantine));
        }
    };

    if let Some(conflict_err) = classify_observed_conflict(
        ctx.entry,
        ctx.target,
        ctx.trusted_after,
        obs,
    ) {
        return match ctx.conflict_mode {
            ConflictMode::FailClosed => handle_fail_closed_quarantine_conflict(
                ctx,
                journal,
                &quarantine,
                obs,
                conflict_err,
            ),
            ConflictMode::PreserveCurrentCopy => {
                let copy = match create_independent_conflict_copy(
                    cas_root,
                    journal,
                    ctx.entry.wal_seq,
                    ctx.target,
                    &quarantine,
                    obs,
                ) {
                    Ok(copy) => copy,
                    Err(err) => {
                        if restore_quarantine_strict(&quarantine, ctx.target)
                            .is_ok()
                        {
                            remove_step_journal(
                                cas_root,
                                &ctx.entry.task_id,
                                ctx.entry.wal_seq,
                            );
                            return Err(err);
                        }
                        return Err(enrich_unrestored_quarantine_err(
                            err,
                            &quarantine,
                        ));
                    }
                };
                finish_after_conflict_copy_published(
                    ctx,
                    journal,
                    &quarantine,
                    copy,
                    None,
                )
            }
        };
    }

    if probe_symlink_metadata(ctx.target)?.is_some() {
        let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
        remove_step_journal(cas_root, &ctx.entry.task_id, ctx.entry.wal_seq);
        return Err(external_err(
            ctx.target,
            ctx.trusted_after,
            "<concurrent-write>",
        ));
    }

    // Persist `DiskCommitted` BEFORE unlinking the verified clean-match
    // `quarantine` so crashing either before or after unlink finishes cleanly,
    // and never propagate post-`DiskCommitted` cleanup errors that would mark
    // an already-deleted step `Failed`.
    #[cfg(unix)]
    sync_parent_dir(ctx.target)?;
    journal.phase = JournalPhase::DiskCommitted;
    write_step_journal(cas_root, journal)?;
    let _ = unlink_quarantine_preserving_peer_readonly(&quarantine);
    #[cfg(unix)]
    let _ = sync_parent_dir(ctx.target);
    Ok(StepApplyOutcome {
        disk_mutated: true,
        preserved_copy: None,
    })
}

fn handle_fail_closed_quarantine_conflict(
    ctx: &StepCtx<'_>,
    journal: &mut PendingRollbackJournal,
    quarantine: &Path,
    obs: Digest,
    conflict_err: E,
) -> RbRes<StepApplyOutcome> {
    let cas_root = ctx.cas.cas_root_path();
    match restore_quarantine_strict(quarantine, ctx.target) {
        Ok(()) => {
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(conflict_err)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            // Concurrent writer created a new `target` while we hashed: publish
            // an independent snapshot of `quarantine` so neither version is lost.
            if create_independent_conflict_copy(
                cas_root,
                journal,
                ctx.entry.wal_seq,
                ctx.target,
                quarantine,
                obs,
            )
            .is_ok()
            {
                let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
                remove_step_journal(
                    cas_root,
                    &ctx.entry.task_id,
                    ctx.entry.wal_seq,
                );
                return Err(conflict_err);
            }
            Err(enrich_unrestored_quarantine_err(conflict_err, quarantine))
        }
        Err(err) => Err(E::Io(io::Error::new(
            err.kind(),
            format!(
                "{err} (quarantined original preserved at '{}')",
                quarantine.display()
            ),
        ))),
    }
}

fn commit_staged_tmp_to_absent_target(
    ctx: &StepCtx<'_>,
    journal: &mut PendingRollbackJournal,
    tmp: &Path,
) -> RbRes<StepApplyOutcome> {
    let cas_root = ctx.cas.cas_root_path();
    match hard_link_non_clobbering(tmp, ctx.target) {
        Ok(()) => {
            let _ = remove_readonly_file(tmp);
            journal.staged_tmp_path = None;
            #[cfg(unix)]
            sync_parent_dir(ctx.target)?;
            journal.phase = JournalPhase::DiskCommitted;
            write_step_journal(cas_root, journal)?;
            Ok(StepApplyOutcome {
                disk_mutated: true,
                preserved_copy: None,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = remove_readonly_file(tmp);
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(external_err(
                ctx.target,
                ctx.trusted_after,
                "<concurrent-write>",
            ))
        }
        Err(err) => {
            let _ = remove_readonly_file(tmp);
            remove_step_journal(
                cas_root,
                &ctx.entry.task_id,
                ctx.entry.wal_seq,
            );
            Err(E::Io(err))
        }
    }
}

fn verify_or_repair_published_conflict_copy(
    ctx: &StepCtx<'_>,
    journal: &mut PendingRollbackJournal,
    quarantine: &Path,
) -> RbRes<PreservedConflictCopy> {
    let existing =
        reconstruct_preserved_copy(ctx.entry.wal_seq, ctx.target, journal)?;
    if let Some(copy) = existing
        && matches!(
            probe_symlink_metadata(&copy.copy_path)?,
            Some(m) if !is_unsafe_link_metadata(&copy.copy_path, &m) && m.is_file()
        )
        && stream_hash_regular_file(&copy.copy_path)
            .is_ok_and(|(obs, _)| obs == copy.observed_sha256)
    {
        return Ok(copy);
    }
    if probe_symlink_metadata(quarantine)?.is_some() {
        let obs = hash_quarantined_regular_file(quarantine, ctx.target)?;
        return create_independent_conflict_copy(
            ctx.cas.cas_root_path(),
            journal,
            ctx.entry.wal_seq,
            ctx.target,
            quarantine,
            obs,
        );
    }
    Err(StoreError::CasIntegrityFailed {
        digest: journal
            .preserved_copy_sha256
            .clone()
            .unwrap_or_else(|| "none".to_owned()),
        reason: format!(
            "published conflict copy missing or corrupted during rollback resume for '{}'",
            ctx.target.display()
        ),
    }
    .into())
}

fn reconstruct_preserved_copy(
    wal_seq: WalSeq,
    target: &Path,
    journal: &PendingRollbackJournal,
) -> RbRes<Option<PreservedConflictCopy>> {
    match (&journal.preserved_copy_path, &journal.preserved_copy_sha256) {
        (Some(path_str), Some(sha_hex)) => {
            let copy_path = PathBuf::from(path_str);
            validate_same_parent_conflict_copy_path(&copy_path, target)?;
            let observed_sha256 =
                Digest::from_hex(sha_hex).map_err(|reason| {
                    StoreError::CasIntegrityFailed {
                        digest: sha_hex.clone(),
                        reason: reason.to_string(),
                    }
                })?;
            Ok(Some(PreservedConflictCopy {
                wal_seq,
                target_path: target.to_path_buf(),
                copy_path,
                observed_sha256,
            }))
        }
        (None, None) => Ok(None),
        _ => Err(StoreError::CasIntegrityFailed {
            digest: "none".to_owned(),
            reason: "corrupted rollback journal preserved_copy fields"
                .to_owned(),
        }
        .into()),
    }
}

fn ensure_cas_object_ready(cas: &CasStore, digest: Digest) -> RbRes<PathBuf> {
    let cas_path = cas.object_path(&digest);
    let cas_ok = matches!(
        probe_symlink_metadata(&cas_path)?,
        Some(m) if !is_unsafe_link_metadata(&cas_path, &m) && m.is_file()
    );
    if !cas_ok {
        return Err(E::MissingCasObject(digest));
    }
    ensure_no_symlink_components(&cas_path)?;
    Ok(cas_path)
}

fn stage_cas_restore_tmp(
    cas: &CasStore,
    digest: Digest,
    target: &Path,
) -> RbRes<PathBuf> {
    let cas_path = ensure_cas_object_ready(cas, digest)?;
    let parent = target_parent(target)?;
    ensure_no_symlink_components(parent)?;
    fs::create_dir_all(parent)?;

    let pid = std::process::id();
    let mut last_err = None;
    for _ in 0..8 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = Uuid::now_v7().simple();
        let tmp = target
            .with_file_name(format!(".flw.rb.{pid:x}.{seq:x}.{nonce}.tmp"));
        let w = match create_private_tmp_file(&tmp) {
            Ok(w) => w,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
                continue;
            }
            Err(err) => return Err(E::Io(err)),
        };
        let res = (|| -> RbRes<()> {
            let mut w = w;
            let mut r = open_regular_reader(&cas_path)?;
            let (obs, _) = copy_stream_with_sha256(&mut r, Some(&mut w))?;
            drop(r);
            if obs != digest {
                drop(w);
                return Err(E::CasIntegrityFailed(digest, obs));
            }
            w.sync_all()?;
            drop(w);
            Ok(())
        })();
        if let Err(err) = res {
            let _ = remove_readonly_file(&tmp);
            return Err(err);
        }
        return Ok(tmp);
    }
    Err(E::Io(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted restore temp filename retries",
        )
    })))
}

fn verify_failed_wal_step(
    entry: &MutationWalEntry,
    target: &Path,
    conflict_mode: ConflictMode,
) -> RbRes<StepApplyOutcome> {
    if conflict_mode == ConflictMode::PreserveCurrentCopy {
        return Ok(StepApplyOutcome::no_op());
    }
    let exists = probe_symlink_metadata(target)?.is_some();
    if let Some(before) = entry.before_sha256 {
        if !exists {
            return Err(external_err(target, Some(before), "<absent>"));
        }
        let (obs, _) = stream_hash_regular_file(target)?;
        check_digest(target, true, Some(before), obs)?;
    } else if exists {
        return Err(external_err(target, None, "<present>"));
    }
    Ok(StepApplyOutcome::no_op())
}

fn classify_observed_conflict(
    entry: &MutationWalEntry,
    target: &Path,
    trusted_after: Option<Digest>,
    obs: Digest,
) -> Option<E> {
    match (entry.intent_state, trusted_after) {
        (_, Some(exp)) if exp == obs => None,
        (W::Prepared, None) => Some(E::PreparedContentUnverified {
            task_id: entry.task_id.as_str().to_owned(),
            wal_seq: entry.wal_seq.as_u64(),
            path: target.to_path_buf(),
            observed: obs.to_hex(),
        }),
        (_, exp) => Some(external_err(target, exp, &obs.to_hex())),
    }
}

fn absent_conflict_err(
    entry: &MutationWalEntry,
    target: &Path,
    trusted_after: Option<Digest>,
) -> E {
    if entry.intent_state == W::Prepared && trusted_after.is_none() {
        E::PreparedContentUnverified {
            task_id: entry.task_id.as_str().to_owned(),
            wal_seq: entry.wal_seq.as_u64(),
            path: target.to_path_buf(),
            observed: "<absent>".to_owned(),
        }
    } else {
        external_err(target, trusted_after, "<absent>")
    }
}

fn target_parent(target: &Path) -> RbRes<&Path> {
    target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            E::UnsafeTargetPath(target.to_path_buf(), "no parent".to_owned())
        })
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) -> io::Result<()> {
    if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        sync_dir_if_unix(p)?;
    }
    Ok(())
}

fn ensure_dir_supports_hard_link(parent: &Path) -> RbRes<()> {
    ensure_no_symlink_components(parent)?;
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = Uuid::now_v7().simple();
    let probe_src = parent.join(format!(".flw.hl.{pid:x}.{seq:x}.{nonce}.tmp"));
    let probe_dst =
        parent.join(format!(".flw.hl2.{pid:x}.{seq:x}.{nonce}.tmp"));
    let file = create_private_tmp_file(&probe_src)?;
    drop(file);
    let link_res = hard_link_non_clobbering(&probe_src, &probe_dst);
    let _ = remove_readonly_file(&probe_dst);
    let _ = remove_readonly_file(&probe_src);
    link_res.map_err(E::Io)
}

fn allocate_quarantine_path(parent: &Path) -> RbRes<PathBuf> {
    let pid = std::process::id();
    for _ in 0..8 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = Uuid::now_v7().simple();
        let cand = parent.join(format!(".flw.q.{pid:x}.{seq:x}.{nonce}.tmp"));
        if probe_symlink_metadata(&cand)?.is_none() {
            return Ok(cand);
        }
    }
    Err(E::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted quarantine filename retries",
    )))
}

fn open_quarantined_regular_reader(
    quarantine: &Path,
    target: &Path,
) -> RbRes<std::fs::File> {
    let lmeta = fs::symlink_metadata(quarantine)?;
    if is_unsafe_link_metadata(quarantine, &lmeta) || !lmeta.is_file() {
        return Err(E::UnsafeTargetPath(
            target.to_path_buf(),
            "target is not a safe regular file".to_owned(),
        ));
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ (0x1) | FILE_SHARE_DELETE (0x4): deliberately omits
        // FILE_SHARE_WRITE (0x2) so any external writer holding an active write
        // handle (including via peer hard links) triggers ERROR_SHARING_VIOLATION.
        const SHARE_READ_DELETE: u32 = 0x1 | 0x4;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).share_mode(SHARE_READ_DELETE);
        fs::open_with(quarantine, &opts)?
    };
    #[cfg(not(windows))]
    let file = open_regular_reader(quarantine).map_err(|err| {
        if err.kind() == io::ErrorKind::InvalidInput {
            E::UnsafeTargetPath(target.to_path_buf(), err.to_string())
        } else {
            E::Io(err)
        }
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(E::UnsafeTargetPath(
            target.to_path_buf(),
            "quarantined target is not a regular file".to_owned(),
        ));
    }
    Ok(file)
}

fn hash_quarantined_regular_file(
    quarantine: &Path,
    target: &Path,
) -> RbRes<Digest> {
    let mut file = open_quarantined_regular_reader(quarantine, target)?;
    let (obs, _) = copy_stream_with_sha256(&mut file, None)?;
    drop(file);
    Ok(obs)
}

/// Unlinks a quarantined user file without stripping `FILE_ATTRIBUTE_READONLY`
/// from any surviving NTFS peer hard link (on Windows, clearing readonly on
/// the path mutates the shared MFT record, so we hold an attribute handle and
/// restore `readonly` before closing it).
fn unlink_quarantine_preserving_peer_readonly(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_READ_ATTRIBUTES: u32 = 0x0080;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

        if let Ok(meta) = fs::symlink_metadata(path)
            && !is_unsafe_link_metadata(path, &meta)
            && meta.is_file()
            && meta.permissions().readonly()
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
                .share_mode(SHARE_ALL)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
            if let Ok(handle) = fs::open_with(path, &opts)
                && let Ok(hmeta) = handle.metadata()
                && !hmeta.file_type().is_symlink()
                && hmeta.is_file()
            {
                let mut writable = hmeta.permissions();
                #[expect(
                    clippy::permissions_set_readonly_false,
                    reason = "Windows requires clearing FILE_ATTRIBUTE_READONLY before unlinking; restored immediately on the open handle for surviving peer hard links"
                )]
                writable.set_readonly(false);
                let _ = handle.set_permissions(writable);
                let res = fs::remove_file(path);
                let mut readonly = hmeta.permissions();
                readonly.set_readonly(true);
                let _ = handle.set_permissions(readonly);
                drop(handle);
                return res;
            }
        }
    }
    remove_readonly_file(path)
}

/// Strictly non-clobbering restore of `quarantine -> target`.
/// NEVER falls back to overwriting `fs::rename`.
fn restore_quarantine_strict(
    quarantine: &Path,
    target: &Path,
) -> io::Result<()> {
    hard_link_non_clobbering(quarantine, target)?;
    let _ = unlink_quarantine_preserving_peer_readonly(quarantine);
    #[cfg(unix)]
    let _ = sync_parent_dir(target);
    Ok(())
}

/// Attempts non-clobbering restore after a probe error. Returns `true` ONLY
/// when `quarantine` was restored back to `target` (safe to clear the journal);
/// NEVER calls overwriting `fs::rename`.
fn restore_quarantine_after_probe_err(
    quarantine: &Path,
    target: &Path,
) -> bool {
    let is_regular = matches!(
        probe_symlink_metadata(quarantine),
        Ok(Some(m)) if !is_unsafe_link_metadata(quarantine, &m) && m.is_file()
    );
    if is_regular {
        restore_quarantine_strict(quarantine, target).is_ok()
    } else {
        false
    }
}

fn enrich_unrestored_quarantine_err(err: E, quarantine: &Path) -> E {
    E::Io(io::Error::other(format!(
        "{err} (quarantined original preserved at '{}')",
        quarantine.display()
    )))
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> &str {
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    if end == 0 { "file" } else { &input[..end] }
}

/// Streams `quarantine` into a brand-new private inode (`.flw.cs.*`), syncs it,
/// verifies its on-disk digest matches `expected_obs`, and publishes it to a
/// non-clobbering `.flowy-conflict.*.bak` path so peer hard links cannot mutate
/// the preserved copy.
fn create_independent_conflict_copy(
    cas_root: &Path,
    journal: &mut PendingRollbackJournal,
    wal_seq: WalSeq,
    target: &Path,
    quarantine: &Path,
    expected_obs: Digest,
) -> RbRes<PreservedConflictCopy> {
    let parent = target_parent(target)?;
    ensure_no_symlink_components(parent)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            E::UnsafeTargetPath(
                target.to_path_buf(),
                "invalid file name".to_owned(),
            )
        })?;
    let truncated_stem = truncate_utf8_bytes(file_name, 120);
    let quarantine_was_readonly =
        fs::symlink_metadata(quarantine).is_ok_and(|m| {
            !is_unsafe_link_metadata(quarantine, &m)
                && m.is_file()
                && m.permissions().readonly()
        });

    let pid = std::process::id();
    let (staging_path, staging_writer) = {
        let mut last_err = None;
        let mut created = None;
        for _ in 0..8 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = Uuid::now_v7().simple();
            let cand =
                parent.join(format!(".flw.cs.{pid:x}.{seq:x}.{nonce}.tmp"));
            match create_private_tmp_file(&cand) {
                Ok(w) => {
                    created = Some((cand, w));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = Some(err);
                }
                Err(err) => return Err(E::Io(err)),
            }
        }
        match created {
            Some(pair) => pair,
            None => {
                return Err(E::Io(last_err.unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "exhausted conflict staging retries",
                    )
                })));
            }
        }
    };

    journal.conflict_staging_path =
        Some(staging_path.to_string_lossy().into_owned());
    if let Err(err) = write_step_journal(cas_root, journal) {
        drop(staging_writer);
        let _ = remove_readonly_file(&staging_path);
        journal.conflict_staging_path = None;
        return Err(err);
    }

    let copy_res = (|| -> RbRes<()> {
        let mut w = staging_writer;
        let mut reader = open_quarantined_regular_reader(quarantine, target)?;
        let (copied_sha, _) =
            copy_stream_with_sha256(&mut reader, Some(&mut w))?;
        drop(reader);
        w.sync_all()?;
        drop(w);
        if copied_sha != expected_obs {
            return Err(external_err(
                target,
                Some(expected_obs),
                &copied_sha.to_hex(),
            ));
        }
        let (persisted_sha, _) = stream_hash_regular_file(&staging_path)?;
        if persisted_sha != expected_obs {
            return Err(E::CasIntegrityFailed(expected_obs, persisted_sha));
        }
        Ok(())
    })();
    if let Err(err) = copy_res {
        let _ = remove_readonly_file(&staging_path);
        journal.conflict_staging_path = None;
        let _ = write_step_journal(cas_root, journal);
        return Err(err);
    }

    let ts = current_epoch_ms().max(0);
    let mut last_err = None;
    for _ in 0..8 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let copy_name =
            format!("{truncated_stem}.flowy-conflict.{ts}.{pid:x}.{seq:x}.bak");
        let copy_path = parent.join(copy_name);
        match hard_link_non_clobbering(&staging_path, &copy_path) {
            Ok(()) => {
                let _ = remove_readonly_file(&staging_path);
                if quarantine_was_readonly
                    && let Ok(meta) = fs::symlink_metadata(&copy_path)
                    && !is_unsafe_link_metadata(&copy_path, &meta)
                    && meta.is_file()
                {
                    let mut perms = meta.permissions();
                    perms.set_readonly(true);
                    let _ = fs::set_permissions(&copy_path, perms);
                }
                #[cfg(unix)]
                sync_parent_dir(target)?;
                journal.conflict_staging_path = None;
                journal.preserved_copy_path =
                    Some(copy_path.to_string_lossy().into_owned());
                journal.preserved_copy_sha256 = Some(expected_obs.to_hex());
                journal.phase = JournalPhase::ConflictCopyPublished;
                write_step_journal(cas_root, journal)?;
                return Ok(PreservedConflictCopy {
                    wal_seq,
                    target_path: target.to_path_buf(),
                    copy_path,
                    observed_sha256: expected_obs,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(err) => {
                let _ = remove_readonly_file(&staging_path);
                journal.conflict_staging_path = None;
                let _ = write_step_journal(cas_root, journal);
                return Err(E::Io(err));
            }
        }
    }
    let _ = remove_readonly_file(&staging_path);
    journal.conflict_staging_path = None;
    let _ = write_step_journal(cas_root, journal);
    Err(E::Io(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted conflict copy filename retries",
        )
    })))
}

fn new_detaching_journal(
    ctx: &StepCtx<'_>,
    quarantine: &Path,
    staged_tmp: Option<&Path>,
) -> PendingRollbackJournal {
    PendingRollbackJournal {
        version: JOURNAL_VERSION,
        plan_id: ctx.plan_id.to_owned(),
        task_id: ctx.entry.task_id.as_str().to_owned(),
        wal_seq: ctx.entry.wal_seq.as_u64(),
        target_path: ctx.entry.target_path.clone(),
        conflict_mode: PersistedConflictMode::from_mode(ctx.conflict_mode),
        before_sha256: ctx.entry.before_sha256.map(|d| d.to_hex()),
        quarantine_path: quarantine.to_string_lossy().into_owned(),
        staged_tmp_path: staged_tmp.map(|p| p.to_string_lossy().into_owned()),
        conflict_staging_path: None,
        preserved_copy_path: None,
        preserved_copy_sha256: None,
        phase: JournalPhase::Detaching,
    }
}

fn journal_dir(cas_root: &Path) -> PathBuf {
    cas_root.join(JOURNAL_DIR_NAME)
}

fn journal_path(cas_root: &Path, task_id: &TaskId, wal_seq: WalSeq) -> PathBuf {
    let key = ContentDigest::from_bytes(
        format!("{}\0{}", task_id.as_str(), wal_seq.as_u64()).as_bytes(),
    );
    journal_dir(cas_root).join(format!("{}.json", key.to_hex()))
}

fn write_step_journal(
    cas_root: &Path,
    record: &PendingRollbackJournal,
) -> RbRes<()> {
    ensure_no_symlink_components(cas_root)?;
    ensure_no_reparse_ancestors(cas_root)?;
    let dir = journal_dir(cas_root);
    fs::create_dir_all_private(&dir)?;
    ensure_no_symlink_components(&dir)?;
    ensure_no_reparse_ancestors(&dir)?;
    let tid = TaskId::new(record.task_id.clone())?;
    let path = journal_path(cas_root, &tid, WalSeq::new(record.wal_seq));
    let bytes = serde_json::to_vec(record).map_err(|err| {
        E::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("serialize rollback journal failed: {err}"),
        ))
    })?;
    atomic_write_durable(&path, &bytes)?;
    Ok(())
}

fn read_journal_file(path: &Path) -> RbRes<PendingRollbackJournal> {
    let file = open_regular_reader(path)?;
    let mut buf = Vec::new();
    let read_len = file.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut buf)?;
    if (read_len as u64) > MAX_JOURNAL_BYTES {
        return Err(StoreError::CasIntegrityFailed {
            digest: "none".to_owned(),
            reason: format!(
                "rollback journal '{}' exceeds max size",
                path.display()
            ),
        }
        .into());
    }
    serde_json::from_slice(&buf).map_err(|err| {
        StoreError::CasIntegrityFailed {
            digest: "none".to_owned(),
            reason: format!(
                "rollback journal '{}' parse failed: {err}",
                path.display()
            ),
        }
        .into()
    })
}

fn validate_journal_dir_if_present(cas_root: &Path) -> RbRes<bool> {
    ensure_no_symlink_components(cas_root)?;
    ensure_no_reparse_ancestors(cas_root)?;
    let dir = journal_dir(cas_root);
    let Some(meta) = probe_symlink_metadata(&dir)? else {
        return Ok(false);
    };
    if is_unsafe_link_metadata(&dir, &meta) || !meta.is_dir() {
        return Err(StoreError::CasIntegrityFailed {
            digest: "none".to_owned(),
            reason: format!(
                "rollback journal dir '{}' is not a safe directory",
                dir.display()
            ),
        }
        .into());
    }
    ensure_no_symlink_components(&dir)?;
    ensure_no_reparse_ancestors(&dir)?;
    Ok(true)
}

fn load_step_journal(
    cas_root: &Path,
    entry: &MutationWalEntry,
    target: &Path,
) -> RbRes<Option<PendingRollbackJournal>> {
    if !validate_journal_dir_if_present(cas_root)? {
        return Ok(None);
    }
    let path = journal_path(cas_root, &entry.task_id, entry.wal_seq);
    let Some(meta) = probe_symlink_metadata(&path)? else {
        return Ok(None);
    };
    if is_unsafe_link_metadata(&path, &meta) || !meta.is_file() {
        return Err(StoreError::CasIntegrityFailed {
            digest: "none".to_owned(),
            reason: format!(
                "rollback journal '{}' is not a regular file",
                path.display()
            ),
        }
        .into());
    }
    let rec = read_journal_file(&path)?;
    let expected_before = entry.before_sha256.map(|d| d.to_hex());
    if rec.version != JOURNAL_VERSION
        || rec.task_id != entry.task_id.as_str()
        || rec.wal_seq != entry.wal_seq.as_u64()
        || rec.target_path != entry.target_path
        || rec.before_sha256 != expected_before
    {
        return Err(StoreError::CasIntegrityFailed {
            digest: expected_before.unwrap_or_else(|| "none".to_owned()),
            reason: format!(
                "rollback journal '{}' metadata does not match WAL ({}, seq {})",
                path.display(),
                entry.task_id.as_str(),
                entry.wal_seq.as_u64()
            ),
        }
        .into());
    }
    validate_same_parent_private_path(
        Path::new(&rec.quarantine_path),
        target,
        ".flw.q.",
    )?;
    if let Some(ref p) = rec.staged_tmp_path {
        validate_same_parent_private_path(Path::new(p), target, ".flw.rb.")?;
    }
    if let Some(ref p) = rec.conflict_staging_path {
        validate_same_parent_private_path(Path::new(p), target, ".flw.cs.")?;
    }
    if let Some(ref p) = rec.preserved_copy_path {
        validate_same_parent_conflict_copy_path(Path::new(p), target)?;
        let Some(ref hex) = rec.preserved_copy_sha256 else {
            return Err(StoreError::CasIntegrityFailed {
                digest: "none".to_owned(),
                reason: "rollback journal missing preserved_copy_sha256"
                    .to_owned(),
            }
            .into());
        };
        Digest::from_hex(hex).map_err(|reason| {
            StoreError::CasIntegrityFailed {
                digest: hex.clone(),
                reason: reason.to_string(),
            }
        })?;
    }
    Ok(Some(rec))
}

fn validate_same_parent_private_path(
    candidate: &Path,
    target: &Path,
    expected_prefix: &str,
) -> RbRes<()> {
    validate_target_path(candidate)?;
    let same_parent = candidate.parent() == target.parent();
    let valid_name = candidate
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(expected_prefix));
    if !same_parent || !valid_name {
        return Err(E::UnsafeTargetPath(
            candidate.to_path_buf(),
            format!(
                "journal path must be same-parent with prefix '{expected_prefix}'"
            ),
        ));
    }
    Ok(())
}

fn validate_same_parent_conflict_copy_path(
    candidate: &Path,
    target: &Path,
) -> RbRes<()> {
    validate_target_path(candidate)?;
    let same_parent = candidate.parent() == target.parent();
    let valid_name = candidate
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            n.contains(".flowy-conflict.")
                && Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("bak"))
        });
    if !same_parent || !valid_name {
        return Err(E::UnsafeTargetPath(
            candidate.to_path_buf(),
            "journal conflict copy path must be same-parent .flowy-conflict.*.bak"
                .to_owned(),
        ));
    }
    Ok(())
}

fn cleanup_validated_private_path(
    candidate: &Path,
    target: &Path,
    expected_prefix: &str,
) {
    if validate_same_parent_private_path(candidate, target, expected_prefix)
        .is_ok()
    {
        if expected_prefix == ".flw.q." {
            let _ = unlink_quarantine_preserving_peer_readonly(candidate);
        } else {
            let _ = remove_readonly_file(candidate);
        }
    }
}

#[cfg(not(test))]
fn hard_link_non_clobbering(original: &Path, link: &Path) -> io::Result<()> {
    fs::hard_link(original, link)
}

#[cfg(test)]
mod test_fault_injection {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    use flowy_core::fs;

    #[derive(Clone)]
    pub(super) enum HardLinkFault {
        None,
        UnsupportedPrefix(&'static str),
        UnsupportedPostDetachWithExternalCreate {
            external_target: PathBuf,
            payload: Vec<u8>,
            created: bool,
        },
    }

    thread_local! {
        static FAULT: RefCell<HardLinkFault> = const { RefCell::new(HardLinkFault::None) };
    }

    pub(super) struct FaultGuard;

    impl FaultGuard {
        pub(super) fn install(fault: HardLinkFault) -> Self {
            FAULT.with(|cell| *cell.borrow_mut() = fault);
            Self
        }
    }

    impl Drop for FaultGuard {
        fn drop(&mut self) {
            FAULT.with(|cell| *cell.borrow_mut() = HardLinkFault::None);
        }
    }

    pub(super) fn hard_link_non_clobbering(
        original: &Path,
        link: &Path,
    ) -> io::Result<()> {
        let name = original
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let injected = FAULT.with(|cell| {
            let mut fault = cell.borrow_mut();
            match &mut *fault {
                HardLinkFault::UnsupportedPrefix(pfx)
                    if name.starts_with(*pfx) =>
                {
                    Some(Err(io::Error::from(io::ErrorKind::Unsupported)))
                }
                HardLinkFault::UnsupportedPostDetachWithExternalCreate {
                    external_target,
                    payload,
                    created,
                } if name.starts_with(".flw.rb.")
                    || name.starts_with(".flw.q.") =>
                {
                    if !*created {
                        *created = true;
                        let write_res = (|| -> io::Result<()> {
                            let mut f = fs::create_new(&*external_target)?;
                            f.write_all(payload)?;
                            f.sync_all()?;
                            drop(f);
                            Ok(())
                        })();
                        if let Err(err) = write_res {
                            return Some(Err(err));
                        }
                    }
                    Some(Err(io::Error::from(io::ErrorKind::Unsupported)))
                }
                HardLinkFault::None
                | HardLinkFault::UnsupportedPrefix(_)
                | HardLinkFault::UnsupportedPostDetachWithExternalCreate {
                    ..
                } => None,
            }
        });
        match injected {
            Some(res) => res,
            None => fs::hard_link(original, link),
        }
    }
}

#[cfg(test)]
use test_fault_injection::hard_link_non_clobbering;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use flowy_core::fs;

    use super::test_fault_injection::{FaultGuard, HardLinkFault};
    #[cfg(windows)]
    use super::unlink_quarantine_preserving_peer_readonly;
    use super::{
        JournalPhase, PendingRollbackJournal, PersistedConflictMode,
        has_step_journal, journal_path, write_step_journal,
    };
    use crate::capability::HostImmutableConfig;
    use crate::cas_store::CasStore;
    use crate::ids::{BootId, ContentDigest, TaskId, WalSeq};
    use crate::rollback_executor::{
        RollbackError as E, RollbackExecutor, RollbackPlanState,
    };
    use crate::sqlite_runtime::{RuntimeStore, WalIntentState};

    struct UnitWs(PathBuf);

    impl UnitWs {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "flowy-rbq-unit-{tag}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }

        fn open(
            &self,
            boot: &str,
        ) -> (Arc<RuntimeStore>, CasStore, RollbackExecutor) {
            let store = Arc::new(
                RuntimeStore::open(
                    self.0.join("runtime.sqlite3"),
                    BootId::new(boot).expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open store"),
            );
            let cas = CasStore::for_workspace(&self.0, Arc::clone(&store))
                .expect("open cas");
            let exec = RollbackExecutor::new(cas.clone());
            (store, cas, exec)
        }
    }

    impl Drop for UnitWs {
        fn drop(&mut self) {
            #[cfg(windows)]
            {
                let cas_dir = self.0.join(".flowy").join("cas");
                for dir in [&cas_dir, &self.0] {
                    if let Ok(entries) = fs::read_dir(dir) {
                        for entry in entries.flatten() {
                            if let Ok(meta) = entry.metadata() {
                                let mut perms = meta.permissions();
                                if perms.readonly() {
                                    #[expect(
                                        clippy::permissions_set_readonly_false,
                                        reason = "Windows test teardown clears read-only test files"
                                    )]
                                    perms.set_readonly(false);
                                    let _ = fs::set_permissions(
                                        entry.path(),
                                        perms,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pre_detach_hard_link_unsupported_rejects_without_moving_target() {
        let ws = UnitWs::new("pre-detach-unsupported");
        let (store, _, exec) = ws.open("b1");
        let target = ws.0.join("file.txt");
        let tid = TaskId::new("tid-pre-detach").expect("tid");
        fs::write(&target, b"base").expect("seed");
        let w = exec
            .record_prepared_mutation(&tid, &target, None)
            .expect("prep");
        fs::write(&target, b"tool").expect("tool");
        exec.commit_mutation(
            &tid,
            w.wal_seq,
            ContentDigest::from_bytes(b"tool"),
        )
        .expect("commit");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");

        let _fault =
            FaultGuard::install(HardLinkFault::UnsupportedPrefix(".flw."));
        let err = exec
            .execute_plan(&plan.plan_id)
            .expect_err("unsupported hard_link must reject before detach");
        assert!(matches!(
            err,
            super::E::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::Unsupported
        ));
        assert_eq!(fs::read(&target).expect("target untouched"), b"tool");
        assert_eq!(
            store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
            WalIntentState::Committed
        );
        let leftovers: Vec<_> = fs::read_dir(&ws.0)
            .expect("dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".flw."))
            .collect();
        assert_eq!(leftovers.len(), 0);
    }

    #[test]
    fn post_detach_hard_link_unsupported_never_clobbers_concurrent_external_save()
     {
        // Codex Required B fault injection: pre-detach probe `.flw.hl.` succeeds,
        // `target` is detached to `.flw.q.`, then BOTH `.flw.rb.` and `.flw.q.`
        // hard_link return `Unsupported` while an external writer creates
        // `"new concurrent save"` at `target`. The external save MUST survive!
        let ws = UnitWs::new("post-detach-unsupported");
        let (store, cas, exec) = ws.open("b2");
        let target = ws.0.join("file.txt");
        let tid = TaskId::new("tid-post-detach").expect("tid");
        fs::write(&target, b"base").expect("seed");
        let w = exec
            .record_prepared_mutation(&tid, &target, None)
            .expect("prep");
        fs::write(&target, b"tool").expect("tool");
        exec.commit_mutation(
            &tid,
            w.wal_seq,
            ContentDigest::from_bytes(b"tool"),
        )
        .expect("commit");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");

        let _fault = FaultGuard::install(
            HardLinkFault::UnsupportedPostDetachWithExternalCreate {
                external_target: target.clone(),
                payload: b"new concurrent save".to_vec(),
                created: false,
            },
        );
        let err = exec
            .execute_plan(&plan.plan_id)
            .expect_err("post-detach unsupported hard_link must fail closed");
        let msg = err.to_string();
        assert!(
            msg.contains("quarantined original preserved at"),
            "error must report recovery location when unrestored: {msg}"
        );
        // Critical invariant: external concurrent save was NEVER clobbered!
        assert_eq!(
            fs::read(&target).expect("external save survived"),
            b"new concurrent save"
        );
        assert_eq!(
            store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
            WalIntentState::Committed
        );
        // Durable journal remains on disk pointing to the quarantined original.
        assert!(
            fs::exists(journal_path(cas.cas_root_path(), &tid, w.wal_seq))
                .expect("journal exists")
        );
    }

    #[test]
    fn journal_crash_recovery_from_conflict_copy_published_and_disk_committed()
    {
        // Codex Required A milestones 2 & 3: simulate crash after
        // `ConflictCopyPublished` (before target restore / Step 5) and after
        // `DiskCommitted` (before Step 5), plus double reopen idempotence.
        for existing in [true, false] {
            let ws = UnitWs::new(if existing {
                "crash-copy-existing"
            } else {
                "crash-copy-new"
            });
            let (store, cas, exec) = ws.open("seed-copy");
            let target = ws.0.join("doc.txt");
            if existing {
                fs::write(&target, b"orig-v0").expect("seed");
            }
            let tid = TaskId::new("tid-copy-crash").expect("tid");
            let w = exec
                .record_prepared_mutation(&tid, &target, None)
                .expect("prep");
            fs::write(&target, b"user-bytes-copy").expect("user edit");
            let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
            let q = ws.0.join(".flw.q.1.1.deadbeef.tmp");
            fs::rename(&target, &q).expect("detach");
            let copy = ws.0.join("doc.txt.flowy-conflict.1.1.1.bak");
            fs::write(&copy, b"user-bytes-copy").expect("publish copy");
            let rb = ws.0.join(".flw.rb.1.1.deadbeef.tmp");
            fs::write(&rb, b"half-written-tmp").expect("leftover rb");

            let conn = store.lock_conn().expect("conn");
            conn.execute(
                "UPDATE rollback_plans SET state = 'in_progress' WHERE plan_id = ?1",
                rusqlite::params![&plan.plan_id],
            )
            .expect("mark in_progress");
            drop(conn);

            let journal = PendingRollbackJournal {
                version: 1,
                plan_id: plan.plan_id.clone(),
                task_id: tid.as_str().to_owned(),
                wal_seq: w.wal_seq.as_u64(),
                target_path: target.to_string_lossy().into_owned(),
                conflict_mode: PersistedConflictMode::PreserveCurrentCopy,
                before_sha256: w.before_sha256.map(|d| d.to_hex()),
                quarantine_path: q.to_string_lossy().into_owned(),
                staged_tmp_path: Some(rb.to_string_lossy().into_owned()),
                conflict_staging_path: None,
                preserved_copy_path: Some(copy.to_string_lossy().into_owned()),
                preserved_copy_sha256: Some(
                    ContentDigest::from_bytes(b"user-bytes-copy").to_hex(),
                ),
                phase: JournalPhase::ConflictCopyPublished,
            };
            write_step_journal(cas.cas_root_path(), &journal)
                .expect("write journal");
            drop((exec, cas, store));

            let (store2, cas2, exec2) = ws.open("reopen-copy");
            let first = exec2
                .resume_incomplete_plans_report()
                .expect("first resume");
            assert_eq!(first.completed.len(), 1);
            assert_eq!(first.failed_task_ids.len(), 0);
            assert_eq!(first.completed[0].preserved_copies.len(), 1);
            assert_eq!(first.completed[0].preserved_copies[0].copy_path, copy);
            assert_eq!(
                fs::read(&copy).expect("copy intact"),
                b"user-bytes-copy"
            );
            if existing {
                assert_eq!(fs::read(&target).expect("restored"), b"orig-v0");
            } else {
                assert!(!fs::exists(&target).expect("absent"));
            }
            assert!(!fs::exists(&q).expect("q cleaned"));
            assert!(!fs::exists(&rb).expect("rb cleaned"));
            assert_eq!(
                store2.list_mutation_wal(&tid).expect("wal")[0].intent_state,
                WalIntentState::RolledBack
            );
            assert_eq!(
                exec2
                    .get_plan(&plan.plan_id)
                    .expect("get")
                    .expect("plan")
                    .state,
                RollbackPlanState::Completed
            );
            assert_eq!(
                cas2.quota_snapshot().expect("q0").used_rollback_bytes,
                0
            );
            let second = exec2
                .resume_incomplete_plans_report()
                .expect("second resume");
            assert_eq!(second.completed.len(), 0);
            assert_eq!(second.failed_task_ids.len(), 0);
        }

        // Milestone 3: crash after `DiskCommitted` before Step 5 SQLite commit.
        let ws = UnitWs::new("crash-disk-committed");
        let (store, cas, exec) = ws.open("seed-committed");
        let target = ws.0.join("committed.txt");
        fs::write(&target, b"base-v0").expect("seed");
        let tid = TaskId::new("tid-disk-committed").expect("tid");
        let w = exec
            .record_prepared_mutation(&tid, &target, None)
            .expect("prep");
        fs::write(&target, b"tool-v1").expect("tool");
        exec.commit_mutation(
            &tid,
            w.wal_seq,
            ContentDigest::from_bytes(b"tool-v1"),
        )
        .expect("commit");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        let q = ws.0.join(".flw.q.2.2.beefcafe.tmp");
        let rb = ws.0.join(".flw.rb.2.2.beefcafe.tmp");
        fs::write(&q, b"tool-v1").expect("residual q");
        fs::write(&rb, b"base-v0").expect("residual rb");
        fs::write(&target, b"base-v0").expect("restored target");
        let conn = store.lock_conn().expect("conn");
        conn.execute(
            "UPDATE rollback_plans SET state = 'in_progress' WHERE plan_id = ?1",
            rusqlite::params![&plan.plan_id],
        )
        .expect("mark in_progress");
        drop(conn);
        let journal = PendingRollbackJournal {
            version: 1,
            plan_id: plan.plan_id,
            task_id: tid.as_str().to_owned(),
            wal_seq: w.wal_seq.as_u64(),
            target_path: target.to_string_lossy().into_owned(),
            conflict_mode: PersistedConflictMode::FailClosed,
            before_sha256: w.before_sha256.map(|d| d.to_hex()),
            quarantine_path: q.to_string_lossy().into_owned(),
            staged_tmp_path: Some(rb.to_string_lossy().into_owned()),
            conflict_staging_path: None,
            preserved_copy_path: None,
            preserved_copy_sha256: None,
            phase: JournalPhase::DiskCommitted,
        };
        write_step_journal(cas.cas_root_path(), &journal).expect("write");
        drop((exec, cas, store));

        let (store2, cas2, exec2) = ws.open("reopen-committed");
        let first = exec2
            .resume_incomplete_plans_report()
            .expect("first resume");
        assert_eq!(first.completed.len(), 1);
        assert_eq!(first.failed_task_ids.len(), 0);
        assert_eq!(fs::read(&target).expect("target"), b"base-v0");
        assert!(!fs::exists(&q).expect("residual q removed"));
        assert!(!fs::exists(&rb).expect("residual rb removed"));
        assert_eq!(
            store2.list_mutation_wal(&tid).expect("wal")[0].intent_state,
            WalIntentState::RolledBack
        );
        assert_eq!(cas2.quota_snapshot().expect("q0").used_rollback_bytes, 0);
        let second = exec2
            .resume_incomplete_plans_report()
            .expect("second resume");
        assert_eq!(second.completed.len(), 0);
        assert_eq!(second.failed_task_ids.len(), 0);
    }

    #[test]
    fn fail_closed_conflict_copy_published_crash_stays_fail_closed_and_journal_blocks_abort()
     {
        // L2 Required #1 regression: crash after FailClosed safety-net
        // `ConflictCopyPublished` MUST stay fail-closed on resume (never mark
        // WAL RolledBack / Completed) for both existing and new files.
        for existing in [true, false] {
            let ws = UnitWs::new(if existing {
                "fc-copy-crash-existing"
            } else {
                "fc-copy-crash-new"
            });
            let (store, cas, exec) = ws.open("fc-seed");
            let target = ws.0.join("doc.txt");
            if existing {
                fs::write(&target, b"base").expect("seed");
            }
            let tid = TaskId::new("tid-fc-copy-crash").expect("tid");
            let w = exec
                .record_prepared_mutation(&tid, &target, None)
                .expect("prep");
            fs::write(&target, b"human-a").expect("human a");
            let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
            let q = ws.0.join(".flw.q.9.9.abcdef12.tmp");
            fs::rename(&target, &q).expect("detach");
            fs::write(&target, b"human-b").expect("concurrent recreate");
            let copy = ws.0.join("doc.txt.flowy-conflict.9.9.9.bak");
            fs::write(&copy, b"human-a").expect("safety copy");

            let conn = store.lock_conn().expect("conn");
            conn.execute(
                "UPDATE rollback_plans SET state = 'in_progress' WHERE plan_id = ?1",
                rusqlite::params![&plan.plan_id],
            )
            .expect("mark in_progress");
            drop(conn);

            let journal = PendingRollbackJournal {
                version: 1,
                plan_id: plan.plan_id.clone(),
                task_id: tid.as_str().to_owned(),
                wal_seq: w.wal_seq.as_u64(),
                target_path: target.to_string_lossy().into_owned(),
                conflict_mode: PersistedConflictMode::FailClosed,
                before_sha256: w.before_sha256.map(|d| d.to_hex()),
                quarantine_path: q.to_string_lossy().into_owned(),
                staged_tmp_path: None,
                conflict_staging_path: None,
                preserved_copy_path: Some(copy.to_string_lossy().into_owned()),
                preserved_copy_sha256: Some(
                    ContentDigest::from_bytes(b"human-a").to_hex(),
                ),
                phase: JournalPhase::ConflictCopyPublished,
            };
            write_step_journal(cas.cas_root_path(), &journal).expect("write");
            drop((exec, cas, store));

            let (store2, _, exec2) = ws.open("fc-reopen");
            let res = exec2
                .resume_incomplete_plans_report()
                .expect("resume fail-closed");
            assert_eq!(res.completed.len(), 0);
            assert_eq!(res.failed_task_ids, vec![tid.clone()]);
            assert_eq!(
                exec2
                    .get_plan(&plan.plan_id)
                    .expect("get")
                    .expect("plan")
                    .state,
                RollbackPlanState::Failed
            );
            assert_eq!(
                store2.list_mutation_wal(&tid).expect("wal")[0].intent_state,
                WalIntentState::Prepared
            );
            assert_eq!(fs::read(&target).expect("human-b kept"), b"human-b");
            assert_eq!(fs::read(&copy).expect("human-a copy kept"), b"human-a");
            assert!(!fs::exists(&q).expect("q cleaned"));
        }

        // L2 Required #2 regression: live step journal on a Failed plan MUST
        // block `abort_prepared_mutation`, `commit_mutation`, and
        // `record_prepared_written_digest` fail-closed.
        let ws = UnitWs::new("journal-blocks-abort");
        let (store, cas, exec) = ws.open("jba");
        let target = ws.0.join("new_detached.txt");
        let tid = TaskId::new("tid-jba").expect("tid");
        let w = exec
            .record_prepared_mutation(&tid, &target, None)
            .expect("prep new");
        fs::write(&target, b"user-new-bytes").expect("user write");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        let q = ws.0.join(".flw.q.7.7.12345678.tmp");
        fs::rename(&target, &q).expect("detach");
        let conn = store.lock_conn().expect("conn");
        conn.execute(
            "UPDATE rollback_plans SET state = 'failed', last_error = 'injected' WHERE plan_id = ?1",
            rusqlite::params![&plan.plan_id],
        )
        .expect("mark failed");
        drop(conn);
        let journal = PendingRollbackJournal {
            version: 1,
            plan_id: plan.plan_id,
            task_id: tid.as_str().to_owned(),
            wal_seq: w.wal_seq.as_u64(),
            target_path: target.to_string_lossy().into_owned(),
            conflict_mode: PersistedConflictMode::PreserveCurrentCopy,
            before_sha256: None,
            quarantine_path: q.to_string_lossy().into_owned(),
            staged_tmp_path: None,
            conflict_staging_path: None,
            preserved_copy_path: None,
            preserved_copy_sha256: None,
            phase: JournalPhase::Detaching,
        };
        write_step_journal(cas.cas_root_path(), &journal).expect("write");

        assert!(
            exec.abort_prepared_mutation(&tid, w.wal_seq).is_err(),
            "abort must fail closed while step journal is live"
        );
        assert!(
            exec.commit_mutation(
                &tid,
                w.wal_seq,
                ContentDigest::from_bytes(b"user-new-bytes"),
            )
            .is_err(),
            "commit_mutation must fail closed while step journal is live"
        );
        assert!(
            exec.record_prepared_written_digest(
                &tid,
                w.wal_seq,
                ContentDigest::from_bytes(b"user-new-bytes"),
            )
            .is_err(),
            "record_prepared_written_digest must fail closed while step journal is live"
        );
        assert_eq!(
            store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
            WalIntentState::Prepared
        );
        assert_eq!(fs::read(&q).expect("q intact"), b"user-new-bytes");

        // Exploit #3 regression: `record_prepared_mutation` must also fail
        // closed while a live step journal exists for `tid` (both when target
        // is absent after detach and when a replacement file exists at target).
        assert!(
            exec.record_prepared_mutation(&tid, &target, None).is_err(),
            "record_prepared_mutation must fail closed while step journal is live (absent target)"
        );
        fs::write(&target, b"replacement-after-detach").expect("write repl");
        assert!(
            exec.record_prepared_mutation(&tid, &target, None).is_err(),
            "record_prepared_mutation must fail closed while step journal is live (present target)"
        );
        assert_eq!(
            store.list_mutation_wal(&tid).expect("wal count").len(),
            1,
            "no wal_seq=2 may be appended while step journal is live"
        );

        // Re-audit Required #1 regression: a residual journal file on an
        // already-`RolledBack` row (crash strictly between Step 5 commit and
        // `remove_step_journal`) MUST NOT brick subsequent mutations on `tid`.
        {
            let ws_rb = UnitWs::new("residual-rolled-back-journal");
            let (store_rb, cas_rb, exec_rb) = ws_rb.open("rb-res");
            let doc = ws_rb.0.join("doc.txt");
            let tid_rb = TaskId::new("tid-rb-res").expect("tid");
            fs::write(&doc, b"v0").expect("seed");
            let w1 = exec_rb
                .record_prepared_mutation(&tid_rb, &doc, None)
                .expect("prep 1");
            fs::write(&doc, b"v1").expect("write 1");
            exec_rb
                .commit_mutation(
                    &tid_rb,
                    w1.wal_seq,
                    ContentDigest::from_bytes(b"v1"),
                )
                .expect("commit 1");
            let plan_rb =
                exec_rb.plan_rollback(&tid_rb, WalSeq::ZERO).expect("plan");
            exec_rb.execute_plan(&plan_rb.plan_id).expect("undo 1");
            write_step_journal(
                cas_rb.cas_root_path(),
                &PendingRollbackJournal {
                    version: 1,
                    plan_id: plan_rb.plan_id,
                    task_id: tid_rb.as_str().to_owned(),
                    wal_seq: w1.wal_seq.as_u64(),
                    target_path: doc.to_string_lossy().into_owned(),
                    conflict_mode: PersistedConflictMode::FailClosed,
                    before_sha256: w1.before_sha256.map(|d| d.to_hex()),
                    quarantine_path: ws_rb
                        .0
                        .join(".flw.q.9.9.abcdef01.tmp")
                        .to_string_lossy()
                        .into_owned(),
                    staged_tmp_path: None,
                    conflict_staging_path: None,
                    preserved_copy_path: None,
                    preserved_copy_sha256: None,
                    phase: JournalPhase::DiskCommitted,
                },
            )
            .expect("write residual");
            let w2 = exec_rb
                .record_prepared_mutation(&tid_rb, &doc, None)
                .expect(
                    "residual RolledBack journal must not block new prepare",
                );
            assert_eq!(w2.wal_seq, WalSeq::new(2));
            fs::write(&doc, b"v2").expect("write 2");
            exec_rb
                .commit_mutation(
                    &tid_rb,
                    w2.wal_seq,
                    ContentDigest::from_bytes(b"v2"),
                )
                .expect(
                    "commit 2 must succeed past residual RolledBack journal",
                );
            assert_eq!(
                store_rb.list_mutation_wal(&tid_rb).expect("wals").len(),
                2
            );
        }

        // Re-audit Required #2 regression: a live journal at `seq = 2` on a
        // `Failed` plan MUST block `abort_prepared_mutation`, `commit_mutation`,
        // and `record_prepared_written_digest` on earlier `seq = 1`.
        {
            let ws_hi = UnitWs::new("higher-seq-journal-blocks-lower");
            let (store_hi, cas_hi, exec_hi) = ws_hi.open("hi-j");
            let doc = ws_hi.0.join("shared.txt");
            let tid_hi = TaskId::new("tid-hi-j").expect("tid");
            let w1 = exec_hi
                .record_prepared_mutation(&tid_hi, &doc, None)
                .expect("prep 1");
            fs::write(&doc, b"v1-partial").expect("write 1");
            let w2 = exec_hi
                .record_prepared_mutation(&tid_hi, &doc, None)
                .expect("prep 2");
            fs::write(&doc, b"v2-committed").expect("write 2");
            exec_hi
                .commit_mutation(
                    &tid_hi,
                    w2.wal_seq,
                    ContentDigest::from_bytes(b"v2-committed"),
                )
                .expect("commit 2");
            let plan_hi =
                exec_hi.plan_rollback(&tid_hi, WalSeq::ZERO).expect("plan");
            let q2 = ws_hi.0.join(".flw.q.8.8.11223344.tmp");
            fs::rename(&doc, &q2).expect("detach");
            let conn = store_hi.lock_conn().expect("conn");
            conn.execute(
                "UPDATE rollback_plans SET state = 'failed', last_error = 'injected' WHERE plan_id = ?1",
                rusqlite::params![&plan_hi.plan_id],
            )
            .expect("mark failed");
            drop(conn);
            write_step_journal(
                cas_hi.cas_root_path(),
                &PendingRollbackJournal {
                    version: 1,
                    plan_id: plan_hi.plan_id,
                    task_id: tid_hi.as_str().to_owned(),
                    wal_seq: w2.wal_seq.as_u64(),
                    target_path: doc.to_string_lossy().into_owned(),
                    conflict_mode: PersistedConflictMode::FailClosed,
                    before_sha256: w2.before_sha256.map(|d| d.to_hex()),
                    quarantine_path: q2.to_string_lossy().into_owned(),
                    staged_tmp_path: None,
                    conflict_staging_path: None,
                    preserved_copy_path: None,
                    preserved_copy_sha256: None,
                    phase: JournalPhase::Detaching,
                },
            )
            .expect("write seq2 journal");
            assert!(
                exec_hi
                    .abort_prepared_mutation(&tid_hi, w1.wal_seq)
                    .is_err(),
                "live seq=2 journal must block abort on seq=1"
            );
            assert!(
                exec_hi
                    .commit_mutation(
                        &tid_hi,
                        w1.wal_seq,
                        ContentDigest::from_bytes(b"v1-partial"),
                    )
                    .is_err(),
                "live seq=2 journal must block commit on seq=1"
            );
            assert!(
                exec_hi
                    .record_prepared_written_digest(
                        &tid_hi,
                        w1.wal_seq,
                        ContentDigest::from_bytes(b"v1-partial"),
                    )
                    .is_err(),
                "live seq=2 journal must block record_prepared_written_digest on seq=1"
            );
            assert_eq!(
                store_hi.list_mutation_wal(&tid_hi).expect("wal")[0]
                    .intent_state,
                WalIntentState::Prepared
            );
        }
    }

    #[test]
    fn new_file_recreated_while_quarantined_fails_closed_without_completing() {
        // Exploit #1 regression: brand-new file delete (`before_sha256 == None`)
        // in both `Detaching` (clean match & PreserveCurrentCopy) and
        // `ConflictCopyPublished` (including `FailClosed -> PreserveCurrentCopy`
        // upgrade) MUST detect an externally recreated `target` and fail closed
        // instead of marking WAL `RolledBack` + plan `Completed`.
        for (explicit, start_published) in
            [(true, false), (false, false), (true, true)]
        {
            let ws = UnitWs::new(&format!(
                "newfile-recreate-{explicit}-{start_published}"
            ));
            let (store, cas, exec) = ws.open("nf-rec");
            let target = ws.0.join("new_doc.txt");
            let tid = TaskId::new("tid-nf-rec").expect("tid");
            let w = exec
                .record_prepared_mutation(&tid, &target, None)
                .expect("prep");
            fs::write(&target, b"human-a").expect("write a");
            if !explicit {
                exec.commit_mutation(
                    &tid,
                    w.wal_seq,
                    ContentDigest::from_bytes(b"human-a"),
                )
                .expect("commit");
            }
            let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
            let q = ws.0.join(".flw.q.1.1.deadbeef.tmp");
            fs::rename(&target, &q).expect("detach");
            fs::write(&target, b"human-b").expect("recreate");

            let conn = store.lock_conn().expect("conn");
            conn.execute(
                "UPDATE rollback_plans SET state = 'in_progress' WHERE plan_id = ?1",
                rusqlite::params![&plan.plan_id],
            )
            .expect("in_progress");
            drop(conn);

            let copy_path = if start_published {
                let cp = ws.0.join("new_doc.txt.flowy-conflict.1.1.1.bak");
                fs::write(&cp, b"human-a").expect("seed copy");
                Some(cp)
            } else {
                None
            };
            let journal = PendingRollbackJournal {
                version: 1,
                plan_id: plan.plan_id.clone(),
                task_id: tid.as_str().to_owned(),
                wal_seq: w.wal_seq.as_u64(),
                target_path: target.to_string_lossy().into_owned(),
                conflict_mode: if explicit && !start_published {
                    PersistedConflictMode::PreserveCurrentCopy
                } else {
                    PersistedConflictMode::FailClosed
                },
                before_sha256: None,
                quarantine_path: q.to_string_lossy().into_owned(),
                staged_tmp_path: None,
                conflict_staging_path: None,
                preserved_copy_path: copy_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                preserved_copy_sha256: copy_path
                    .as_ref()
                    .map(|_| ContentDigest::from_bytes(b"human-a").to_hex()),
                phase: if start_published {
                    JournalPhase::ConflictCopyPublished
                } else {
                    JournalPhase::Detaching
                },
            };
            write_step_journal(cas.cas_root_path(), &journal)
                .expect("write journal");
            drop((exec, cas, store));

            let (store2, _, exec2) = ws.open("nf-rec-reopen");
            if start_published {
                let err = exec2
                    .execute_plan_preserving_conflicts(&plan.plan_id)
                    .expect_err("recreated target must fail closed even on PreserveCurrentCopy upgrade");
                assert!(matches!(err, E::TargetModifiedExternally { .. }));
            } else {
                let rep =
                    exec2.resume_incomplete_plans_report().expect("resume");
                assert_eq!(rep.completed.len(), 0);
                assert_eq!(rep.failed_task_ids, vec![tid.clone()]);
            }
            assert_eq!(
                exec2
                    .get_plan(&plan.plan_id)
                    .expect("get")
                    .expect("plan")
                    .state,
                RollbackPlanState::Failed
            );
            assert_ne!(
                store2.list_mutation_wal(&tid).expect("wal")[0].intent_state,
                WalIntentState::RolledBack
            );
            assert_eq!(fs::read(&target).expect("human-b kept"), b"human-b");
            assert!(!fs::exists(&q).expect("q cleaned"));
            let cas_root = ws.0.join(".flowy").join("cas");
            assert!(
                !has_step_journal(&cas_root, &tid, w.wal_seq)
                    .expect("journal check")
            );
            if let Some(cp) = copy_path {
                assert_eq!(fs::read(&cp).expect("copy kept"), b"human-a");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_quarantine_unlink_preserves_peer_readonly_and_deletes_single_link()
     {
        let ws = UnitWs::new("win-peer-ro");
        // Single-link readonly file must still delete cleanly without lingering.
        let single = ws.0.join(".flw.q.single.tmp");
        fs::write(&single, b"solo").expect("write solo");
        let mut perms =
            fs::symlink_metadata(&single).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&single, perms).expect("set ro");
        unlink_quarantine_preserving_peer_readonly(&single)
            .expect("unlink solo readonly");
        assert!(!fs::exists(&single).expect("solo gone"));
        fs::write(&single, b"recreated").expect("recreate at same path");

        // Peer hard link must keep FILE_ATTRIBUTE_READONLY after rollback unlinks quarantine.
        let (_, _, exec) = ws.open("win-peer-ro-open");
        let target = ws.0.join("mydoc.txt");
        let peer = ws.0.join("other-name.txt");
        let tid = TaskId::new("tid-peer-ro").expect("tid");
        fs::write(&target, b"orig").expect("orig");
        exec.record_prepared_mutation(&tid, &target, None)
            .expect("prep");
        fs::write(&target, b"edited").expect("edit");
        fs::hard_link(&target, &peer).expect("peer link");
        let mut p = fs::symlink_metadata(&target).expect("tmeta").permissions();
        p.set_readonly(true);
        fs::set_permissions(&target, p).expect("set target ro");
        assert!(
            fs::symlink_metadata(&peer)
                .expect("pmeta")
                .permissions()
                .readonly()
        );

        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        exec.execute_plan_preserving_conflicts(&plan.plan_id)
            .expect("undo");
        assert!(
            fs::symlink_metadata(&peer)
                .expect("pmeta after")
                .permissions()
                .readonly(),
            "peer hard link must retain FILE_ATTRIBUTE_READONLY after rollback"
        );
    }
}
