//! Live W1A/W1C runtime mutation guard, CAS+WAL write hooks, and host-only
//! verified rollback / summary lookup backed by the single shared `RuntimeStore`.
//!
//! Owns:
//! - Production RAII `GuardedWriteHook` wired into `write_file` and `edit_file`
//! - `.flowy/` host metadata & `.flowy/reports/` write hard-rejection
//! - Volume safety check (blocking exFAT/FAT32/FAT/SMB/UNC/network shares)
//! - Host-only `execute_verified_rollback` (never exposed as a model tool)
//! - Live freshness-checked `resolve_latest_verify_summary`

#[cfg(test)]
use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::tools::{GuardedWriteHook, PreparedWriteToken};
#[cfg(test)]
use flowy_agent_core::tools::{PostWriteCommitHook, PreWriteBackupHook};
use flowy_agent_store::{
    CasStore, ContentDigest, MutationWalEntry, PreparedMutationGuard,
    ReportStaleReason, RollbackExecutor, RollbackReport, RunId, RuntimeStore,
    TaskId, VerifyReportRecord, WalIntentState, WalSeq,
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

/// One-shot target key predicate consuming an explicitly approved
/// `ActionReversibility::IrreversibleLocal` bypass armed by `PreToolHook`.
pub(in crate::handle) type IrreversibleBypassCheck =
    Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Canonicalizes a mutation target into the same normalized key used by both
/// `PreToolHook` and `mutation_guard` for one-shot irreversible-write bypasses.
pub(in crate::handle) fn normalize_irreversible_bypass_key(
    workspace_root: &Path,
    raw_target: &Path,
) -> Result<String, String> {
    let target = normalize_mutation_target_path(workspace_root, raw_target)?;
    Ok(crate::handle::guards::normalize_cwd_key(&target))
}

struct ApprovedIrreversibleWriteToken {
    task_id: String,
    target: PathBuf,
}

impl PreparedWriteToken for ApprovedIrreversibleWriteToken {
    fn commit(self: Box<Self>, written_bytes: &[u8]) -> Result<(), String> {
        tracing::info!(
            target: "flowy.storage",
            task_id = %self.task_id,
            target = %self.target.display(),
            written_bytes = written_bytes.len(),
            "committed explicitly approved irreversible write without CAS rollback backup"
        );
        Ok(())
    }

    fn abort(self: Box<Self>, reason: &str) -> Result<(), String> {
        tracing::warn!(
            target: "flowy.storage",
            task_id = %self.task_id,
            target = %self.target.display(),
            reason = %reason,
            "approved irreversible write aborted before completion"
        );
        Ok(())
    }
}

struct LivePreparedWriteToken {
    guard: PreparedMutationGuard,
    target: PathBuf,
}

impl PreparedWriteToken for LivePreparedWriteToken {
    fn commit(self: Box<Self>, written_bytes: &[u8]) -> Result<(), String> {
        let digest = ContentDigest::from_bytes(written_bytes);
        self.guard.commit(digest).map_err(|e| e.to_string())
    }

    fn abort(self: Box<Self>, _reason: &str) -> Result<(), String> {
        let tid = self.guard.entry().task_id.clone();
        let wal_seq = self.guard.entry().wal_seq;
        let target = self.target;
        if let Err(err) = self.guard.abort() {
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
}

fn prepare_validated_mutation_target(
    volume_checked: &Arc<Mutex<Option<Result<(), String>>>>,
    workspace_root: &Path,
    raw_target: &Path,
) -> Result<PathBuf, String> {
    if let Some(code) = reserved_flowy_write_denial(workspace_root, raw_target)
    {
        return Err(format!(
            "{code}: model tools cannot write inside .flowy/ host metadata or reports"
        ));
    }
    let vol_result = {
        let mut guard = lock(volume_checked);
        if let Some(cached) = guard.as_ref() {
            cached.clone()
        } else {
            let checked = check_workspace_volume_for_write(workspace_root);
            *guard = Some(checked.clone());
            checked
        }
    };
    vol_result?;

    let target = normalize_mutation_target_path(workspace_root, raw_target)?;
    if let Some(code) = reserved_flowy_write_denial(workspace_root, &target) {
        return Err(format!(
            "{code}: model tools cannot write inside .flowy/ host metadata or reports"
        ));
    }
    Ok(target)
}

fn begin_live_prepared_mutation_for_target(
    store: &Arc<RuntimeStore>,
    task_id: &str,
    workspace_root: &Path,
    target: PathBuf,
) -> Result<(PathBuf, PreparedMutationGuard), String> {
    let tid = TaskId::new(task_id).map_err(|e| e.to_string())?;
    let cas = CasStore::for_workspace(workspace_root, Arc::clone(store))
        .map_err(|e| e.to_string())?;
    let executor = RollbackExecutor::new(cas);
    // Pass `None` so `VolumeFileId` is captured atomically from the exact CAS
    // backup handle AFTER acquiring Level-1 `WriterSharedGuard`.
    let guard = executor
        .begin_prepared_mutation(&tid, &target, None)
        .map_err(|e| e.to_string())?;
    Ok((target, guard))
}

#[cfg(test)]
fn begin_live_prepared_mutation(
    store: &Arc<RuntimeStore>,
    volume_checked: &Arc<Mutex<Option<Result<(), String>>>>,
    task_id: &str,
    workspace_root: &Path,
    raw_target: &Path,
) -> Result<(PathBuf, PreparedMutationGuard), String> {
    let target = prepare_validated_mutation_target(
        volume_checked,
        workspace_root,
        raw_target,
    )?;
    begin_live_prepared_mutation_for_target(
        store,
        task_id,
        workspace_root,
        target,
    )
}

/// Builds the production RAII [`GuardedWriteHook`] for a task's
/// `ScopedBusinessWrite` root backed by the shared [`RuntimeStore`].
///
/// Each invocation acquires the Level-1 shared `<db>-writer.lock`, snapshots
/// any existing target bytes into CAS with `writer_protocol = 5`, and binds the
/// guard directly to the blocking write frame so completion or panic unwind
/// always releases the OS lock cleanly without path-keyed pending maps.
/// When `irreversible_bypass` consumes a one-shot target key armed by
/// `PreToolHook` after explicit `IrreversibleLocal` user approval, returns an
/// [`ApprovedIrreversibleWriteToken`] after `.flowy/` and volume safety checks.
pub(in crate::handle) fn build_guarded_write_hook(
    store: Arc<RuntimeStore>,
    task_id: String,
    workspace_root: PathBuf,
    irreversible_bypass: Option<IrreversibleBypassCheck>,
) -> GuardedWriteHook {
    let volume_checked: Arc<Mutex<Option<Result<(), String>>>> =
        Arc::new(Mutex::new(None));
    Arc::new(move |raw_target: &Path| {
        let target = prepare_validated_mutation_target(
            &volume_checked,
            &workspace_root,
            raw_target,
        )?;
        if let Some(check) = irreversible_bypass.as_ref() {
            let target_key = crate::handle::guards::normalize_cwd_key(&target);
            if check(&target_key) {
                tracing::info!(
                    target: "flowy.storage",
                    task_id = %task_id,
                    target = %target.display(),
                    "approved irreversible write bypassed CAS rollback backup"
                );
                return Ok(Box::new(ApprovedIrreversibleWriteToken {
                    task_id: task_id.clone(),
                    target,
                }));
            }
        }
        let (target, guard) = begin_live_prepared_mutation_for_target(
            &store,
            &task_id,
            &workspace_root,
            target,
        )?;
        Ok(Box::new(LivePreparedWriteToken { guard, target }))
    })
}

/// A separately confirmed external path must use a CAS owned by that
/// directory. Never relax the original workspace CAS boundary.
pub(in crate::handle) fn build_permitted_write_hook(
    store: Arc<RuntimeStore>,
    task_id: String,
    workspace_root: PathBuf,
    irreversible_bypass: Option<IrreversibleBypassCheck>,
    permit: Arc<Mutex<Option<String>>>,
) -> GuardedWriteHook {
    let local = build_guarded_write_hook(
        Arc::clone(&store),
        task_id.clone(),
        workspace_root,
        irreversible_bypass.clone(),
    );
    Arc::new(move |target| {
        let Some(raw) = target.to_str() else {
            return local(target);
        };
        let external = {
            let mut current = super::super::lock(&permit);
            if current.as_deref() == Some(raw) {
                current.take()
            } else {
                None
            }
        };
        if external.is_none() {
            return local(target);
        }
        let parent = target.parent().ok_or("missing external parent")?;
        if !crate::handle::guards::host_local_write_allowed(raw)
            || crate::handle::host_state::is_overbroad_external_root(parent)
        {
            return Err("unsafe external write target".into());
        }
        let hook = build_guarded_write_hook(
            Arc::clone(&store),
            task_id.clone(),
            parent.to_path_buf(),
            irreversible_bypass.clone(),
        );
        hook(target)
    })
}

/// Test-only split-hook adapter preserving legacy `(PreWriteBackupHook,
/// PostWriteCommitHook)` test callers on top of the v5 RAII
/// [`PreparedMutationGuard`].
#[cfg(test)]
pub(in crate::handle) fn build_live_write_hooks(
    store: Arc<RuntimeStore>,
    task_id: String,
    workspace_root: PathBuf,
) -> (PreWriteBackupHook, PostWriteCommitHook) {
    let volume_checked: Arc<Mutex<Option<Result<(), String>>>> =
        Arc::new(Mutex::new(None));
    let pending_guards: Arc<
        Mutex<HashMap<PathBuf, VecDeque<PreparedMutationGuard>>>,
    > = Arc::new(Mutex::new(HashMap::new()));

    let pre_store = Arc::clone(&store);
    let pre_task_id = task_id;
    let pre_root = workspace_root.clone();
    let pre_guards = Arc::clone(&pending_guards);
    let pre_hook: PreWriteBackupHook = Arc::new(move |raw_target: &Path| {
        let (target, guard) = begin_live_prepared_mutation(
            &pre_store,
            &volume_checked,
            &pre_task_id,
            &pre_root,
            raw_target,
        )?;
        lock(&pre_guards)
            .entry(target)
            .or_default()
            .push_back(guard);
        Ok(())
    });

    let post_hook: PostWriteCommitHook =
        Arc::new(move |raw_target: &Path, outcome: Result<&[u8], &str>| {
            let target =
                normalize_mutation_target_path(&workspace_root, raw_target)?;
            let guard = {
                let mut map = lock(&pending_guards);
                let popped = map.get_mut(&target).and_then(VecDeque::pop_back);
                if map.get(&target).is_some_and(VecDeque::is_empty) {
                    map.remove(&target);
                }
                popped
            };
            if let Ok(bytes) = outcome {
                let Some(guard) = guard else {
                    return Err(format!(
                        "WAL_SEQUENCE_MISSING: no prepared WAL entry for {}",
                        target.display()
                    ));
                };
                Box::new(LivePreparedWriteToken { guard, target }).commit(bytes)
            } else {
                if let Some(guard) = guard {
                    let reason = outcome.err().unwrap_or("write failed");
                    Box::new(LivePreparedWriteToken { guard, target })
                        .abort(reason)?;
                }
                Ok(())
            }
        });

    (pre_hook, post_hook)
}

/// Host-only rollback execution invoked exclusively from `AgentHandle::undo_verified_mutation`.
pub(in crate::handle) fn execute_verified_rollback(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
    writer_guard: &flowy_agent_store::WriterExclusiveGuard,
) -> Result<RollbackReport, String> {
    execute_verified_rollback_inner(
        store,
        workspace_root,
        task_id,
        target_wal_seq,
        writer_guard,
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
    writer_guard: &flowy_agent_store::WriterExclusiveGuard,
) -> Result<RollbackReport, String> {
    execute_verified_rollback_inner(
        store,
        workspace_root,
        task_id,
        target_wal_seq,
        writer_guard,
        true,
    )
}

fn execute_verified_rollback_inner(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
    writer_guard: &flowy_agent_store::WriterExclusiveGuard,
    preserve_conflicts: bool,
) -> Result<RollbackReport, String> {
    let tid = TaskId::new(task_id).map_err(|e| e.to_string())?;
    let cas = CasStore::open_existing_for_workspace(workspace_root, store)
        .map_err(|e| e.to_string())?;
    let executor = RollbackExecutor::new(cas);
    let plan = executor
        .plan_rollback_with_guard(
            &tid,
            WalSeq::new(target_wal_seq),
            writer_guard,
        )
        .map_err(|e| e.to_string())?;
    if preserve_conflicts {
        executor
            .execute_plan_preserving_conflicts_with_guard(
                &plan.plan_id,
                writer_guard,
            )
            .map_err(|e| e.to_string())
    } else {
        executor
            .execute_plan_with_guard(&plan.plan_id, writer_guard)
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
    pub(in crate::handle) staged: Option<&'a [(String, String, String)]>,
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
            crate::handle::gate_trace::path(
                ctx.pool_task_id,
                office_path,
                match &verdict {
                    FreshnessVerdict::FreshPassed(_) => "report_pass",
                    FreshnessVerdict::FreshNotPassed(_) => "report_not_passed",
                    FreshnessVerdict::Stale { .. } => "report_stale",
                },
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
        crate::handle::gate_trace::path(
            ctx.pool_task_id,
            office_path,
            if home_verified {
                "verified_by_commit"
            } else {
                "no_matching_report_or_verified_commit"
            },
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
    // Before commit the artifact store deliberately hides prepared items.
    // Only a host-issued staging intent for this path and these exact bytes
    // can substitute, and the delivery revision check still applies.
    let staged_exact = ctx.staged.is_some_and(|items| {
        items.iter().any(|(_, path, hash)| {
            hash.eq_ignore_ascii_case(&live_hex)
                && paths_match_normalized(Path::new(path), office_path)
        })
    });
    if !committed_exact && !staged_exact {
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
        let excl = store
            .try_lock_writer_exclusive()
            .expect("try excl")
            .expect("excl");
        let ordinary_err = execute_verified_rollback(
            Arc::clone(&store),
            &ws,
            task_id,
            session_targets[0].target_wal_seq,
            &excl,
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
            &excl,
        )
        .expect("conflict-preserving undo full task");
        drop(excl);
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

    #[test]
    fn external_write_prepares_backup_only_for_the_permitted_file() {
        let root = scratch_dir("external-guarded-write");
        let store = Arc::new(
            RuntimeStore::open(
                root.join("runtime.sqlite"),
                BootId::generate(),
                HostImmutableConfig::default(),
            )
            .unwrap(),
        );
        let ws = root.join("workspace");
        let outside = root.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let path = outside.join("doc.txt");
        std::fs::write(&path, b"before").unwrap();
        let permit =
            Arc::new(Mutex::new(Some(path.to_str().unwrap().to_owned())));
        let hook = build_permitted_write_hook(
            store,
            "external-write".into(),
            ws,
            None,
            permit,
        );
        assert!(hook(&outside.join("other.txt")).is_err());
        let token = hook(&path).unwrap();
        token.abort("dry run").unwrap();
        assert!(hook(&path).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"before");
    }

    #[test]
    fn guarded_write_hook_releases_writer_shared_lock_on_panic_unwind() {
        let root = scratch_dir("guarded-hook-panic-unwind");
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
        let target = ws.join("panic_target.txt");
        std::fs::write(&target, b"before-panic-bytes").expect("seed target");

        let task_id = "task-guarded-panic-1";
        let tid = TaskId::new(task_id).expect("tid");
        let hook = build_guarded_write_hook(
            Arc::clone(&store),
            task_id.into(),
            ws.clone(),
            None,
        );

        let store_check = Arc::clone(&store);
        let target_clone = target.clone();
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            move || {
                let _token = hook(&target_clone).expect("acquire write token");
                // While token lives on stack, exclusive boot recovery lock must return None.
                assert!(
                    store_check
                        .try_lock_writer_exclusive()
                        .expect("try exclusive while live")
                        .is_none(),
                    "exclusive lock must be blocked while PreparedWriteToken is live"
                );
                panic!("simulated blocking write panic before commit/abort");
            },
        ));
        assert!(panic_res.is_err(), "closure must panic");

        // Unwind immediately released WriterSharedGuard; exclusive boot lock succeeds now.
        let excl = store
            .try_lock_writer_exclusive()
            .expect("try exclusive after unwind")
            .expect(
                "exclusive lock must succeed immediately after panic unwind",
            );
        let cas = CasStore::open_existing(
            ws.join(".flowy").join("cas"),
            Arc::clone(&store),
        )
        .expect("open existing cas");
        let exec = RollbackExecutor::new(cas.clone());
        let report = exec
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover unmutated prepared tail");
        assert_eq!(report.recovered, 1);
        assert_eq!(report.errors, 0);
        assert_eq!(
            std::fs::read(&target).expect("read target"),
            b"before-panic-bytes"
        );
        let wal = store.list_mutation_wal(&tid).expect("list wal");
        assert_eq!(wal.len(), 1);
        assert_eq!(wal[0].intent_state, WalIntentState::Failed);
        assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 0);

        drop(excl);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_undo_on_deleted_workspace_fails_closed_without_resurrecting_directory()
     {
        let root = scratch_dir("undo-deleted-ws");
        let store = Arc::new(
            RuntimeStore::open(
                root.join("runtime.sqlite"),
                BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );
        let ws = root.join("deleted_ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let target = ws.join("note.txt");
        std::fs::write(&target, b"v0").expect("seed v0");
        let task_id = "task-undo-deleted-ws";
        let hook = build_guarded_write_hook(
            Arc::clone(&store),
            task_id.into(),
            ws.clone(),
            None,
        );
        let tok = hook(&target).expect("begin");
        std::fs::write(&target, b"v1").expect("write v1");
        tok.commit(b"v1").expect("commit");

        std::fs::remove_dir_all(&ws).expect("delete ws before undo");
        assert!(!flowy_core::fs::exists(&ws).expect("ws gone"));

        let excl = store
            .try_lock_writer_exclusive()
            .expect("try excl")
            .expect("excl");
        let err = execute_verified_rollback(
            Arc::clone(&store),
            &ws,
            task_id,
            0,
            &excl,
        )
        .expect_err("explicit undo on deleted workspace must fail closed");
        drop(excl);
        assert!(
            !err.is_empty(),
            "undo failure should carry diagnostic message"
        );
        assert!(
            !flowy_core::fs::exists(&ws).expect("ws still gone"),
            "explicit undo must NEVER resurrect a deleted workspace directory"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn approved_irreversible_write_bypass_skips_cas_and_fails_closed_without_grant()
     {
        let root = scratch_dir("irreversible-bypass-hook");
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
        let target = ws.join("large_blob.bin");
        std::fs::write(&target, b"original-bytes").expect("seed target");

        let armed_key =
            normalize_irreversible_bypass_key(&ws, &target).expect("key");
        let bypass_slot = Arc::new(Mutex::new(Some(armed_key)));
        let slot_for_hook = Arc::clone(&bypass_slot);
        let bypass_check: IrreversibleBypassCheck =
            Arc::new(move |candidate: &str| {
                let mut guard = lock(&slot_for_hook);
                if guard.as_deref() == Some(candidate) {
                    *guard = None;
                    true
                } else {
                    false
                }
            });

        let task_id = "task-irreversible-bypass-1";
        let tid = TaskId::new(task_id).expect("tid");
        let hook = build_guarded_write_hook(
            Arc::clone(&store),
            task_id.into(),
            ws.clone(),
            Some(bypass_check),
        );

        // 1) Armed one-shot bypass skips CAS backup & WAL recording cleanly.
        let tok1 = hook(&target).expect("approved irreversible write succeeds");
        std::fs::write(&target, b"overwritten-bytes").expect("write");
        tok1.commit(b"overwritten-bytes").expect("commit bypass");
        assert!(
            store.list_mutation_wal(&tid).expect("list wal").is_empty(),
            "approved irreversible bypass must skip CAS rollback backup"
        );
        assert!(
            bypass_slot.lock().expect("lock").is_none(),
            "bypass must be consumed one-shot"
        );

        // 2) Reserved .flowy/ paths MUST still fail closed even if a bypass is armed.
        let flowy_path = ws.join(".flowy").join("reports").join("forged.json");
        let flowy_key = crate::handle::guards::normalize_cwd_key(&flowy_path);
        *bypass_slot.lock().expect("lock") = Some(flowy_key);
        let flowy_err = hook(&flowy_path)
            .err()
            .expect("reserved .flowy path must never bypass");
        assert!(
            flowy_err.contains("RESERVED_FLOWY_PATH")
                || flowy_err.contains(".flowy/"),
            "unexpected .flowy error: {flowy_err}"
        );
        *bypass_slot.lock().expect("lock") = None;

        // 3) Unapproved second write falls back to normal CAS+WAL prepared guard.
        let tok2 = hook(&target).expect("unapproved write uses normal CAS+WAL");
        std::fs::write(&target, b"second-write").expect("write v2");
        tok2.commit(b"second-write").expect("commit normal");
        let wal = store.list_mutation_wal(&tid).expect("list wal");
        assert_eq!(wal.len(), 1);
        assert_eq!(wal[0].intent_state, WalIntentState::Committed);

        let _ = std::fs::remove_dir_all(&root);
    }
}
