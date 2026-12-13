//! Live W1A/W1C runtime mutation guard, CAS+WAL write hooks, and host-only
//! verified rollback / summary lookup backed by the single shared `RuntimeStore`.
//!
//! Owns:
//! - Production `PreWriteBackupHook` & `PostWriteCommitHook` wired into
//!   `write_file`, `edit_file`, and `create_deck`
//! - `.flowy/` host metadata & `.flowy/reports/` write hard-rejection
//! - Volume safety check (blocking exFAT/FAT32/FAT/SMB/UNC/network shares)
//! - Host-only `execute_verified_rollback` (never exposed as a model tool)
//! - Live freshness-checked `resolve_latest_verify_summary`

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::tools::{PostWriteCommitHook, PreWriteBackupHook};
use flowy_agent_store::{
    CasStore, ContentDigest, MutationWalEntry, ReportStaleReason,
    RollbackExecutor, RollbackReport, RunId, RuntimeStore, TaskId,
    VerifyReportRecord, WalIntentState, WalSeq,
};

use crate::handle::guards::resolve_deepest_ancestor;
use crate::handle::{lock, now_ms};
use crate::local_path::strip_verbatim_prefix;
use crate::scope::{ScopeError, TaskScopeGuard, VolumeKind, probe_volume};
use crate::verify::report_binding::{
    FreshnessVerdict, PersistedBoundReport, ReportBindingError,
    compute_host_verified_digest, paths_match_normalized,
    reserved_report_slot_path, sync_stale_report_mirror,
    verify_report_freshness,
};

/// In-memory hint linking a session to its latest persisted verification report
/// so live UI refreshes avoid unnecessary directory scans while still falling
/// back cleanly to `RuntimeStore` across restarts.
#[derive(Clone, Debug)]
pub(in crate::handle) struct LatestVerifyRef {
    pub(in crate::handle) run_id: RunId,
    pub(in crate::handle) task_id: TaskId,
    pub(in crate::handle) workspace_root: PathBuf,
    pub(in crate::handle) artifact_path: PathBuf,
}

/// User-side undo anchor paired with a live [`VerifyReportRecord`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedUndoTarget {
    pub task_id: String,
    pub path: PathBuf,
    pub target_wal_seq: u64,
}

/// Live freshness-checked verification summary plus resolved artifact path and
/// rollback anchors projected into Studio UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedSummaryContext {
    pub report: VerifyReportRecord,
    pub artifact_path: PathBuf,
    pub undo_targets: Vec<VerifiedUndoTarget>,
}

/// Computes a workspace-relative path for `target` when it lies under
/// `workspace_root`, handling both lexical and canonicalized roots across
/// Windows (case-insensitive drives / verbatim prefixes) and macOS (`/var`).
pub(in crate::handle) fn relative_to_workspace(
    workspace_root: &Path,
    target: &Path,
) -> Option<PathBuf> {
    if !target.is_absolute() {
        return Some(target.to_path_buf());
    }
    let clean_target = strip_verbatim_prefix(target);
    let clean_ws = strip_verbatim_prefix(workspace_root);
    if let Some(rel) = strip_prefix_cross_os(&clean_target, &clean_ws) {
        return Some(rel);
    }
    let canon_ws = flowy_core::fs::canonicalize(workspace_root)
        .ok()
        .map(|p| strip_verbatim_prefix(&p))?;
    if let Some(rel) = strip_prefix_cross_os(&clean_target, &canon_ws) {
        return Some(rel);
    }
    let resolved_target =
        strip_verbatim_prefix(&resolve_deepest_ancestor(target));
    strip_prefix_cross_os(&resolved_target, &canon_ws)
        .or_else(|| strip_prefix_cross_os(&resolved_target, &clean_ws))
}

fn strip_prefix_cross_os(path: &Path, root: &Path) -> Option<PathBuf> {
    let root_comps: Vec<Component<'_>> = root
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let path_comps: Vec<Component<'_>> = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if root_comps.is_empty() || path_comps.len() <= root_comps.len() {
        return None;
    }
    for (r, p) in root_comps.iter().zip(path_comps.iter()) {
        if !same_component(r, p) {
            return None;
        }
    }
    let mut tail = PathBuf::new();
    for comp in &path_comps[root_comps.len()..] {
        tail.push(comp.as_os_str());
    }
    Some(tail)
}

fn same_component(a: &Component<'_>, b: &Component<'_>) -> bool {
    match (a, b) {
        (Component::RootDir, Component::RootDir) => true,
        (Component::Prefix(pa), Component::Prefix(pb)) => {
            if cfg!(windows) {
                pa.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&pb.as_os_str().to_string_lossy())
            } else {
                pa.as_os_str() == pb.as_os_str()
            }
        }
        (Component::Normal(sa), Component::Normal(sb)) => {
            if cfg!(windows) {
                sa == sb
                    || sa
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&sb.to_string_lossy())
            } else {
                sa == sb
            }
        }
        _ => false,
    }
}

/// Returns a denial code if `target` attempts to write inside `.flowy/` host
/// metadata or `.flowy/reports/` relative to `workspace_root`.
#[must_use]
pub(in crate::handle) fn reserved_flowy_write_denial(
    workspace_root: &Path,
    target: &Path,
) -> Option<&'static str> {
    let rel = relative_to_workspace(workspace_root, target)?;
    if TaskScopeGuard::is_reserved_report_path(&rel) {
        return Some("RESERVED_REPORT_SLOT");
    }
    if TaskScopeGuard::is_reserved_host_metadata_path(&rel) {
        return Some("RESERVED_HOST_METADATA_PATH");
    }
    None
}

/// Rejects explicitly unsupported volumes (`exFAT`, `FAT32`, `FAT`, `SMB`,
/// `UNC`, network shares) and unsafe/symlink workspace roots while allowing
/// local filesystems (including NTFS, APFS, ext4, btrfs, xfs, tmpfs, overlayfs).
pub(in crate::handle) fn check_workspace_volume_for_write(
    workspace_root: &Path,
) -> Result<(), String> {
    match probe_volume(workspace_root) {
        Err(ScopeError::UnsupportedVolume {
            kind:
                VolumeKind::ExFat
                | VolumeKind::Fat32
                | VolumeKind::Fat
                | VolumeKind::Smb
                | VolumeKind::NetworkShare,
            fs_name,
            remediation,
            ..
        }) => Err(format!("UNSUPPORTED_VOLUME ({fs_name}): {remediation}")),
        Err(ScopeError::UnsafePath { reason, .. }) => {
            Err(format!("UNSAFE_WORKSPACE_PATH: {reason}"))
        }
        Err(ScopeError::SymlinkOrReparseRejected { path }) => {
            Err(format!("SYMLINK_WORKSPACE_REJECTED: {}", path.display()))
        }
        // Local container/CI filesystems such as `overlay` / `overlayfs` or
        // restricted probe environments return `Unknown` after local-path &
        // UNC checks already passed; do not break local temp workspaces.
        Ok(_)
        | Err(
            ScopeError::UnsupportedVolume {
                kind: VolumeKind::Unknown,
                ..
            }
            | ScopeError::Io(_),
        ) => Ok(()),
        Err(other) => Err(other.to_string()),
    }
}

/// Normalizes `target` into a clean canonical absolute path without `.` or `..`
/// segments or Windows verbatim prefixes so `RollbackExecutor` accepts it.
pub(in crate::handle) fn normalize_mutation_target_path(
    workspace_root: &Path,
    target: &Path,
) -> Result<PathBuf, String> {
    let abs = if target.is_absolute() {
        target.to_path_buf()
    } else {
        workspace_root.join(target)
    };
    let stripped = strip_verbatim_prefix(&abs);
    if stripped
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!(
            "parent traversal '..' is forbidden: {}",
            target.display()
        ));
    }
    let resolved = strip_verbatim_prefix(&resolve_deepest_ancestor(&stripped));
    let mut clean = PathBuf::new();
    for comp in resolved.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "parent traversal '..' is forbidden: {}",
                    target.display()
                ));
            }
            other => clean.push(other.as_os_str()),
        }
    }
    if !clean.is_absolute() {
        return Err(format!("target must be absolute: {}", target.display()));
    }
    Ok(clean)
}

/// Builds the paired live `PreWriteBackupHook` and `PostWriteCommitHook` for a
/// task's `ScopedBusinessWrite` root using the process-local shared `RuntimeStore`.
pub(in crate::handle) fn build_live_write_hooks(
    store: Arc<RuntimeStore>,
    task_id: String,
    workspace_root: PathBuf,
) -> (PreWriteBackupHook, PostWriteCommitHook) {
    let volume_checked: Arc<Mutex<Option<Result<(), String>>>> =
        Arc::new(Mutex::new(None));
    let pending_seqs: Arc<Mutex<HashMap<PathBuf, VecDeque<WalSeq>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let pre_store = Arc::clone(&store);
    let pre_task_id = task_id.clone();
    let pre_root = workspace_root.clone();
    let pre_seqs = Arc::clone(&pending_seqs);
    let pre_hook: PreWriteBackupHook = Arc::new(move |raw_target: &Path| {
        if let Some(code) = reserved_flowy_write_denial(&pre_root, raw_target) {
            return Err(format!(
                "{code}: model tools cannot write inside .flowy/ host metadata or reports"
            ));
        }
        let vol_result = {
            let mut guard = lock(&volume_checked);
            if let Some(cached) = guard.as_ref() {
                cached.clone()
            } else {
                let checked = check_workspace_volume_for_write(&pre_root);
                *guard = Some(checked.clone());
                checked
            }
        };
        vol_result?;

        let target = normalize_mutation_target_path(&pre_root, raw_target)?;
        if let Some(code) = reserved_flowy_write_denial(&pre_root, &target) {
            return Err(format!(
                "{code}: model tools cannot write inside .flowy/ host metadata or reports"
            ));
        }
        let tid = TaskId::new(&pre_task_id).map_err(|e| e.to_string())?;
        let file_identity = crate::scope::probe_existing_file_identity(&target)
            .map_err(|e| e.to_string())?;
        let cas = CasStore::for_workspace(&pre_root, Arc::clone(&pre_store))
            .map_err(|e| e.to_string())?;
        let executor = RollbackExecutor::new(cas);
        let entry = executor
            .record_prepared_mutation(&tid, &target, file_identity)
            .map_err(|e| e.to_string())?;
        lock(&pre_seqs)
            .entry(target)
            .or_default()
            .push_back(entry.wal_seq);
        Ok(())
    });

    let post_hook: PostWriteCommitHook = Arc::new(
        move |raw_target: &Path, outcome: Result<&[u8], &str>| {
            let target =
                normalize_mutation_target_path(&workspace_root, raw_target)?;
            let seq = {
                let mut map = lock(&pending_seqs);
                let popped = map.get_mut(&target).and_then(VecDeque::pop_back);
                if map.get(&target).is_some_and(VecDeque::is_empty) {
                    map.remove(&target);
                }
                popped
            };
            let tid = TaskId::new(&task_id).map_err(|e| e.to_string())?;
            let cas =
                CasStore::for_workspace(&workspace_root, Arc::clone(&store))
                    .map_err(|e| e.to_string())?;
            let executor = RollbackExecutor::new(cas);
            if let Ok(bytes) = outcome {
                let Some(wal_seq) = seq else {
                    return Err(format!(
                        "WAL_SEQUENCE_MISSING: no prepared WAL entry for {}",
                        target.display()
                    ));
                };
                let digest = ContentDigest::from_bytes(bytes);
                executor
                    .commit_mutation(&tid, wal_seq, digest)
                    .map_err(|e| e.to_string())
            } else {
                if let Some(wal_seq) = seq
                    && let Err(err) =
                        executor.abort_prepared_mutation(&tid, wal_seq)
                {
                    tracing::warn!(
                        target: "flowy.storage",
                        task_id = %tid,
                        wal_seq = wal_seq.as_u64(),
                        target = %target.display(),
                        error = %err,
                        "post-write abort rejected; preserving prepared WAL entry and rollback backup"
                    );
                    return Err(err.to_string());
                }
                Ok(())
            }
        },
    );

    (pre_hook, post_hook)
}

/// Host-only rollback execution invoked exclusively from `AgentHandle::undo_verified_mutation`.
pub(in crate::handle) fn execute_verified_rollback(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
) -> Result<RollbackReport, String> {
    execute_verified_rollback_inner(
        store,
        workspace_root,
        task_id,
        target_wal_seq,
        false,
    )
}

/// Host-only explicit conflict-preserving rollback execution invoked from
/// `AgentHandle::undo_verified_mutation_preserving_conflicts`.
pub(in crate::handle) fn execute_verified_rollback_preserving_conflicts(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
) -> Result<RollbackReport, String> {
    execute_verified_rollback_inner(
        store,
        workspace_root,
        task_id,
        target_wal_seq,
        true,
    )
}

fn execute_verified_rollback_inner(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
    preserve_conflicts: bool,
) -> Result<RollbackReport, String> {
    let tid = TaskId::new(task_id).map_err(|e| e.to_string())?;
    let cas = CasStore::for_workspace(workspace_root, store)
        .map_err(|e| e.to_string())?;
    let executor = RollbackExecutor::new(cas);
    let plan = executor
        .plan_rollback(&tid, WalSeq::new(target_wal_seq))
        .map_err(|e| e.to_string())?;
    if preserve_conflicts {
        executor
            .execute_plan_preserving_conflicts(&plan.plan_id)
            .map_err(|e| e.to_string())
    } else {
        executor
            .execute_plan(&plan.plan_id)
            .map_err(|e| e.to_string())
    }
}

/// Evaluates live 1-byte freshness for `record` against disk bytes and WAL,
/// failing closed on every error path (never returning `FreshPassed` on error).
pub(in crate::handle) fn evaluate_live_freshness(
    store: &RuntimeStore,
    report_root: Option<&Path>,
    record: &VerifyReportRecord,
    artifact_path: &Path,
) -> FreshnessVerdict {
    match verify_report_freshness(
        store,
        report_root,
        &record.run_id,
        artifact_path,
    ) {
        Ok(verdict) => verdict,
        Err(ReportBindingError::UnsafePath { .. }) => {
            mark_report_stale_fail_closed(
                store,
                report_root,
                record,
                artifact_path,
            )
        }
        Err(ReportBindingError::Io(err))
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::InvalidData
                    | std::io::ErrorKind::InvalidInput
            ) =>
        {
            mark_report_stale_fail_closed(
                store,
                report_root,
                record,
                artifact_path,
            )
        }
        Err(_) => {
            if let Some(reason) = record.stale_reason.clone() {
                FreshnessVerdict::Stale {
                    report: record.clone(),
                    reason,
                }
            } else {
                FreshnessVerdict::FreshNotPassed(record.clone())
            }
        }
    }
}

fn mark_report_stale_fail_closed(
    store: &RuntimeStore,
    report_root: Option<&Path>,
    record: &VerifyReportRecord,
    artifact_path: &Path,
) -> FreshnessVerdict {
    let mut updated = record.clone();
    let reason = ReportStaleReason::ArtifactModifiedAfterVerify {
        expected: updated.artifact_sha256,
        observed: ContentDigest::from_bytes(&[]),
    };
    if updated.stale_reason.is_none() {
        updated.stale_reason = Some(reason.clone());
        let _ = store.with_short_write_tx(|tx| {
            tx.mark_verify_report_stale(&updated.run_id, &reason)
        });
        sync_stale_report_mirror(report_root, artifact_path, &updated);
    }
    FreshnessVerdict::Stale {
        report: updated,
        reason,
    }
}

/// Inputs bundled for per-file Office terminal verification gating.
pub(in crate::handle) struct OfficeGateContext<'a> {
    pub(in crate::handle) rt_store: Option<&'a RuntimeStore>,
    pub(in crate::handle) pool_task_id: &'a str,
    pub(in crate::handle) workspace_root: &'a Path,
    pub(in crate::handle) delivery_root: &'a Path,
    pub(in crate::handle) artifact_store: Option<&'a crate::ArtifactStore>,
    pub(in crate::handle) rec: &'a flowy_agent_core::SessionRecord,
    pub(in crate::handle) expected_sub: Option<&'a str>,
}

/// Verifies that EVERY mutated Office file (`.xlsx`/`.docx`/`.pptx`) in the
/// current turn is individually covered by a `FreshPassed` bound
/// [`VerifyReportRecord`] for `ctx.pool_task_id` OR (strictly in `Home`
/// sessions) a `DeliveryStore`-verified `DeliveryCommit` matching the file's
/// exact live SHA-256 bytes.
pub(in crate::handle) fn verify_all_office_mutations(
    ctx: &OfficeGateContext<'_>,
    mutated_office_paths: &[PathBuf],
    hint: Option<&LatestVerifyRef>,
) -> (Option<FreshnessVerdict>, bool) {
    let reports: Vec<VerifyReportRecord> = ctx
        .rt_store
        .and_then(|rt| {
            let tid = TaskId::new(ctx.pool_task_id).ok()?;
            rt.list_verify_reports_for_task(&tid).ok()
        })
        .unwrap_or_default();
    let expected_revision =
        ctx.rec.work_contract.as_ref().map(|wc| wc.revision.max(1));
    let mut last_passed: Option<FreshnessVerdict> = None;

    for office_path in mutated_office_paths {
        let mut matched_report: Option<VerifyReportRecord> = None;
        if let Some(rt) = ctx.rt_store {
            for candidate in &reports {
                let hint_path = hint
                    .filter(|h| h.run_id == candidate.run_id)
                    .map(|h| h.artifact_path.as_path());
                if let Some(rep_path) = resolve_report_artifact_path(
                    rt,
                    candidate,
                    Some(ctx.workspace_root),
                    hint_path,
                ) && paths_match_normalized(&rep_path, office_path)
                {
                    matched_report = Some(candidate.clone());
                    break;
                }
            }
        }
        if let (Some(rt), Some(report)) = (ctx.rt_store, matched_report) {
            let verdict = evaluate_live_freshness(
                rt,
                Some(ctx.workspace_root),
                &report,
                office_path,
            );
            match verdict {
                FreshnessVerdict::FreshPassed(_) => {
                    last_passed = Some(verdict);
                    continue;
                }
                other => return (Some(other), false),
            }
        }

        // Fallback strictly for `Home` `publish_file` deliveries where
        // `DeliveryStore` already verified THIS exact Office file and
        // `DeliveryCommit` committed its exact live SHA-256 bytes.
        let home_verified = ctx.rec.origin
            == flowy_agent_core::SessionOrigin::Home
            && home_office_file_verified_by_commit(
                ctx,
                office_path,
                expected_revision,
            );
        if !home_verified {
            return (None, false);
        }
    }

    (last_passed, true)
}

fn home_office_file_verified_by_commit(
    ctx: &OfficeGateContext<'_>,
    office_path: &Path,
    expected_revision: Option<u32>,
) -> bool {
    let (Some(sub), Some(store)) = (ctx.expected_sub, ctx.artifact_store)
    else {
        return false;
    };
    let Ok(live_digest) = compute_host_verified_digest(office_path) else {
        return false;
    };
    let live_hex = live_digest.to_hex();
    let committed_exact = ctx.rec.delivery_commits.iter().any(|commit| {
        commit.submission_id == sub
            && commit.completed_successfully
            && commit.artifact_ids.iter().any(|art_id| {
                store.get(art_id).ok().flatten().is_some_and(|rec| {
                    rec.manifest.receipt.sha256.eq_ignore_ascii_case(&live_hex)
                })
            })
    });
    if !committed_exact {
        return false;
    }
    let gate = crate::delivery::DeliveryStore::new(ctx.delivery_root);
    matches!(
        gate.check_for_revision(office_path, expected_revision),
        Ok(None)
    )
}

/// Resolves the artifact path for a persisted [`VerifyReportRecord`] from (in
/// priority order): in-memory hint, `.flowy/reports/<task_id>/<run_id>.json`,
/// or `mutation_wal`.
pub(in crate::handle) fn resolve_report_artifact_path(
    store: &RuntimeStore,
    record: &VerifyReportRecord,
    workspace_root: Option<&Path>,
    hinted_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = hinted_path
        && !path.as_os_str().is_empty()
    {
        return Some(path.to_path_buf());
    }
    if let Some(root) = workspace_root
        && let Ok(slot_path) =
            reserved_report_slot_path(root, &record.task_id, &record.run_id)
        && let Ok(bytes) = flowy_core::fs::read(&slot_path)
        && let Ok(envelope) =
            serde_json::from_slice::<PersistedBoundReport>(&bytes)
        && !envelope.artifact_path.trim().is_empty()
    {
        return Some(PathBuf::from(envelope.artifact_path));
    }
    let wal = store.list_mutation_wal(&record.task_id).ok()?;
    wal.iter()
        .rev()
        .find(|entry| entry.wal_seq == record.wal_seq)
        .or_else(|| wal.last())
        .map(|entry| PathBuf::from(&entry.target_path))
}

/// Preloaded `(task_id, mutation_wal_entries)` pair shared across summary and
/// session-wide undo target projections in a single UI refresh pass.
pub(in crate::handle) type TaskWalEntries = (TaskId, Vec<MutationWalEntry>);

/// Collects active rollback anchors for `task_id` from preloaded `mutation_wal`
/// rows (including both `Committed` mutations and un-aborted `Prepared` rows
/// preserved fail-closed when disk already mutated before a write error).
pub(in crate::handle) fn collect_undo_targets_from_wal(
    task_id: &TaskId,
    entries: &[MutationWalEntry],
) -> Vec<VerifiedUndoTarget> {
    let active: Vec<&MutationWalEntry> = entries
        .iter()
        .filter(|e| {
            matches!(
                e.intent_state,
                WalIntentState::Committed | WalIntentState::Prepared
            )
        })
        .collect();
    let Some(first_active) = active.first() else {
        return Vec::new();
    };
    let target_wal_seq = first_active.wal_seq.as_u64().saturating_sub(1);
    let mut seen_paths: Vec<PathBuf> = Vec::new();
    let mut targets = Vec::new();
    for entry in active.into_iter().rev() {
        let path = PathBuf::from(&entry.target_path);
        if !seen_paths.contains(&path) {
            seen_paths.push(path.clone());
            targets.push(VerifiedUndoTarget {
                task_id: task_id.as_str().to_owned(),
                path,
                target_wal_seq,
            });
        }
    }
    targets
}

/// Collects active rollback anchors for `task_id` (including both `Committed`
/// mutations and un-aborted `Prepared` rows preserved fail-closed).
pub(in crate::handle) fn collect_undo_targets_for_task(
    store: &RuntimeStore,
    task_id: &TaskId,
) -> Vec<VerifiedUndoTarget> {
    let Ok(entries) = store.list_mutation_wal(task_id) else {
        return Vec::new();
    };
    collect_undo_targets_from_wal(task_id, &entries)
}

/// Collects the latest active rollback anchor per mutated file from preloaded
/// `(task_id, mutation_wal_entries)` pairs, ordered newest-first and
/// deduplicated by normalized file path.
pub(in crate::handle) fn collect_latest_session_undo_targets_from_wals(
    task_wals: &[TaskWalEntries],
) -> Vec<VerifiedUndoTarget> {
    let mut candidates: Vec<(i64, u64, VerifiedUndoTarget)> = Vec::new();
    for (task_id, entries) in task_wals {
        let active: Vec<&MutationWalEntry> = entries
            .iter()
            .filter(|e| {
                matches!(
                    e.intent_state,
                    WalIntentState::Committed | WalIntentState::Prepared
                )
            })
            .collect();
        let Some(first_active) = active.first() else {
            continue;
        };
        let target_wal_seq = first_active.wal_seq.as_u64().saturating_sub(1);
        for entry in active {
            candidates.push((
                entry.recorded_at_ms,
                entry.wal_seq.as_u64(),
                VerifiedUndoTarget {
                    task_id: task_id.as_str().to_owned(),
                    path: PathBuf::from(&entry.target_path),
                    target_wal_seq,
                },
            ));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut seen_keys: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut targets = Vec::new();
    for (_, _, target) in candidates {
        let key = normalize_undo_path_key(&target.path);
        if seen_keys.insert(key) {
            targets.push(target);
        }
    }
    targets
}

/// Collects the latest active rollback anchor per mutated file across `task_ids`
/// (including non-Office files such as `.md`/`.txt`/code), ordered newest-first
/// and deduplicated by normalized file path.
pub(in crate::handle) fn collect_latest_session_undo_targets(
    store: &RuntimeStore,
    task_ids: &[TaskId],
) -> Vec<VerifiedUndoTarget> {
    let task_wals: Vec<TaskWalEntries> = task_ids
        .iter()
        .filter_map(|task_id| {
            store
                .list_mutation_wal(task_id)
                .ok()
                .map(|entries| (task_id.clone(), entries))
        })
        .collect();
    collect_latest_session_undo_targets_from_wals(&task_wals)
}

fn normalize_undo_path_key(path: &Path) -> String {
    let stripped = strip_verbatim_prefix(path);
    #[cfg(windows)]
    {
        stripped.to_string_lossy().replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.to_string_lossy().into_owned()
    }
}

/// Helper timestamp in milliseconds for report persistence.
#[must_use]
pub(in crate::handle) fn now_ms_i64() -> i64 {
    i64::try_from(now_ms()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::report_binding::persist_live_verify_report;
    use flowy_agent_store::{
        BootId, CheckOutcome, HostImmutableConfig, NamedCheckOutcome,
    };

    fn scratch_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let raw = std::env::temp_dir().join(format!(
            "flowy-mut-guard-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).expect("create scratch dir");
        let canon = std::fs::canonicalize(&raw).unwrap_or(raw);
        strip_verbatim_prefix(&canon)
    }

    #[test]
    fn failed_write_aborts_prepared_wal_so_subsequent_write_and_verify_stay_fresh()
     {
        let root = scratch_dir("failed-write-abort");
        let store = Arc::new(
            RuntimeStore::open(
                root.join("runtime.sqlite"),
                BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let target = ws.join("notes.txt");
        std::fs::write(&target, b"v0").expect("seed v0");

        let task_id = "task-abort-retry-1";
        let (pre_hook, post_hook) = build_live_write_hooks(
            Arc::clone(&store),
            task_id.into(),
            ws.clone(),
        );

        // Attempt #1 fails after pre_write_backup -> must mark WAL seq 1 `Failed`.
        pre_hook(&target).expect("pre_hook #1");
        post_hook(&target, Err("simulated disk EACCES"))
            .expect("post_hook abort #1");

        // Post-hook without matching pre_hook must fail closed.
        let missing = post_hook(&target, Ok(b"unprepared"));
        assert!(
            missing
                .as_ref()
                .is_err_and(|e| e.contains("WAL_SEQUENCE_MISSING")),
            "expected fail-closed WAL_SEQUENCE_MISSING, got {missing:?}"
        );

        // Attempt #2 succeeds -> WAL seq 2 `Committed`.
        pre_hook(&target).expect("pre_hook #2");
        let v1_bytes = b"v1-committed";
        std::fs::write(&target, v1_bytes).expect("write v1");
        post_hook(&target, Ok(v1_bytes)).expect("post_hook commit #2");

        let tid = TaskId::new(task_id).expect("task id");
        let wal = store.list_mutation_wal(&tid).expect("list wal");
        assert_eq!(wal.len(), 2);
        assert_eq!(wal[0].intent_state, WalIntentState::Failed);
        assert_eq!(wal[1].intent_state, WalIntentState::Committed);

        // Verify persists against seq 2 and freshness evaluates as FreshPassed (NOT Stale!).
        let run_id = RunId::new("run-abort-retry-1").expect("run id");
        let (persisted, _) = persist_live_verify_report(
            &store,
            &ws,
            &target,
            &run_id,
            &tid,
            vec![NamedCheckOutcome {
                check_name: "content_ok".into(),
                outcome: CheckOutcome::Pass,
            }],
            now_ms_i64(),
        )
        .expect("persist bound report");
        assert!(persisted.stale_reason.is_none());

        let verdict =
            evaluate_live_freshness(&store, Some(&ws), &persisted, &target);
        assert!(
            matches!(verdict, FreshnessVerdict::FreshPassed(_)),
            "aborted pre-write must not poison subsequent verified report: {verdict:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn evaluate_live_freshness_fails_closed_on_unsafe_path_and_unreadable_target()
     {
        let root = scratch_dir("freshness-fail-closed");
        let store = Arc::new(
            RuntimeStore::open(
                root.join("runtime.sqlite"),
                BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let target = ws.join("report.xlsx");
        std::fs::write(&target, b"placeholder-bytes").expect("seed target");

        let tid = TaskId::new("task-fail-closed").expect("task id");
        let run_id = RunId::new("run-fail-closed-1").expect("run id");
        let (persisted, _) = persist_live_verify_report(
            &store,
            &ws,
            &target,
            &run_id,
            &tid,
            vec![NamedCheckOutcome {
                check_name: "ok_check".into(),
                outcome: CheckOutcome::Pass,
            }],
            now_ms_i64(),
        )
        .expect("persist report");
        assert!(persisted.is_fully_passed());

        // 1. Lexical traversal path (`UnsafePath`) must NEVER return FreshPassed.
        let unsafe_path = ws.join("..").join("escape.xlsx");
        let verdict_unsafe = evaluate_live_freshness(
            &store,
            Some(&ws),
            &persisted,
            &unsafe_path,
        );
        assert!(
            matches!(verdict_unsafe, FreshnessVerdict::Stale { .. }),
            "UnsafePath must fail closed as Stale, got {verdict_unsafe:?}"
        );

        // 2. Non-NotFound unreadable path (a directory instead of a regular file)
        // must NEVER return FreshPassed.
        let run_id_dir = RunId::new("run-fail-closed-2").expect("run id 2");
        let (persisted2, _) = persist_live_verify_report(
            &store,
            &ws,
            &target,
            &run_id_dir,
            &tid,
            vec![NamedCheckOutcome {
                check_name: "ok_check".into(),
                outcome: CheckOutcome::Pass,
            }],
            now_ms_i64(),
        )
        .expect("persist report 2");
        let verdict_dir =
            evaluate_live_freshness(&store, Some(&ws), &persisted2, &ws);
        assert!(
            !matches!(verdict_dir, FreshnessVerdict::FreshPassed(_)),
            "unreadable directory target must fail closed, got {verdict_dir:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejected_abort_keeps_prepared_anchor_for_ui_undo_and_full_rollback() {
        let root = scratch_dir("prepared-undo-anchor");
        let store = Arc::new(
            RuntimeStore::open(
                root.join("runtime.sqlite"),
                BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let target = ws.join("doc.txt");
        std::fs::write(&target, b"v0").expect("seed v0");

        let task_id = "task-prepared-undo-1";
        let tid = TaskId::new(task_id).expect("tid");
        let (pre_hook, post_hook) = build_live_write_hooks(
            Arc::clone(&store),
            task_id.into(),
            ws.clone(),
        );

        // Attempt #1 mutates disk partially then fails -> abort rejects, keeping seq 1 Prepared.
        pre_hook(&target).expect("pre #1");
        std::fs::write(&target, b"corrupt-partial").expect("partial write");
        assert!(
            post_hook(&target, Err("simulated sync error")).is_err(),
            "post_hook must reject abort when disk already mutated"
        );

        // 3A: Single un-aborted Prepared entry must still expose Undo down to target_wal_seq = 0.
        let targets_partial = collect_undo_targets_for_task(&store, &tid);
        assert_eq!(targets_partial.len(), 1);
        assert_eq!(targets_partial[0].target_wal_seq, 0);

        // Attempt #2 retries and commits seq 2 -> UI undo anchor must STILL target seq 0 (not 1!).
        pre_hook(&target).expect("pre #2");
        std::fs::write(&target, b"v2-good").expect("write v2");
        post_hook(&target, Ok(b"v2-good")).expect("commit #2");

        let targets_retry = collect_undo_targets_for_task(&store, &tid);
        assert_eq!(targets_retry.len(), 1);
        assert_eq!(targets_retry[0].target_wal_seq, 0);

        let session_targets = collect_latest_session_undo_targets(
            &store,
            std::slice::from_ref(&tid),
        );
        assert_eq!(session_targets.len(), 1);
        assert_eq!(session_targets[0].target_wal_seq, 0);

        // 3B: Ordinary rollback rolls back committed seq 2 -> restores `corrupt-partial`,
        // then fails closed at unverified seq 1 without clobbering unknown disk bytes.
        let ordinary_err = execute_verified_rollback(
            Arc::clone(&store),
            &ws,
            task_id,
            session_targets[0].target_wal_seq,
        )
        .expect_err(
            "unverified seq 1 Prepared must fail closed on ordinary undo",
        );
        assert!(
            ordinary_err.contains("has no verified post-write digest"),
            "expected PreparedContentUnverified message, got: {ordinary_err}"
        );
        assert_eq!(
            std::fs::read(&target).expect("partial preserved"),
            b"corrupt-partial"
        );
        assert_eq!(collect_undo_targets_for_task(&store, &tid).len(), 1);

        // 3C: Explicit conflict-preserving rollback saves `corrupt-partial` into a sibling
        // backup copy, restores original v0, and settles rollback quota to 0 B.
        let report = execute_verified_rollback_preserving_conflicts(
            Arc::clone(&store),
            &ws,
            task_id,
            session_targets[0].target_wal_seq,
        )
        .expect("conflict-preserving undo full task");
        assert_eq!(report.preserved_copies.len(), 1);
        assert_eq!(
            std::fs::read(&report.preserved_copies[0].copy_path)
                .expect("read preserved copy"),
            b"corrupt-partial"
        );
        assert_eq!(std::fs::read(&target).expect("read v0"), b"v0");
        assert_eq!(collect_undo_targets_for_task(&store, &tid).len(), 0);
        let cas =
            CasStore::for_workspace(&ws, Arc::clone(&store)).expect("cas");
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}
