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
    CasStore, ContentDigest, ReportStaleReason, RollbackExecutor,
    RollbackReport, RunId, RuntimeStore, TaskId, VerifyReportRecord,
    WalIntentState, WalSeq,
};

use crate::handle::guards::resolve_deepest_ancestor;
use crate::handle::{lock, now_ms};
use crate::local_path::strip_verbatim_prefix;
use crate::scope::{ScopeError, TaskScopeGuard, VolumeKind, probe_volume};
use crate::verify::report_binding::{
    FreshnessVerdict, PersistedBoundReport, ReportBindingError,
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
    let canon_ws = std::fs::canonicalize(workspace_root)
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
        let cas = CasStore::for_workspace(&pre_root, Arc::clone(&pre_store))
            .map_err(|e| e.to_string())?;
        let executor = RollbackExecutor::new(cas);
        let entry = executor
            .record_prepared_mutation(&tid, &target, None)
            .map_err(|e| e.to_string())?;
        lock(&pre_seqs)
            .entry(target)
            .or_default()
            .push_back(entry.wal_seq);
        Ok(())
    });

    let post_hook: PostWriteCommitHook =
        Arc::new(move |raw_target: &Path, bytes: &[u8]| {
            let target =
                normalize_mutation_target_path(&workspace_root, raw_target)?;
            let seq = {
                let mut map = lock(&pending_seqs);
                let popped = map.get_mut(&target).and_then(VecDeque::pop_front);
                if map.get(&target).is_some_and(VecDeque::is_empty) {
                    map.remove(&target);
                }
                popped
            };
            let Some(wal_seq) = seq else {
                return Ok(());
            };
            let tid = TaskId::new(&task_id).map_err(|e| e.to_string())?;
            let cas =
                CasStore::for_workspace(&workspace_root, Arc::clone(&store))
                    .map_err(|e| e.to_string())?;
            let digest = ContentDigest::from_bytes(bytes);
            RollbackExecutor::new(cas)
                .commit_mutation(&tid, wal_seq, digest)
                .map_err(|e| e.to_string())
        });

    (pre_hook, post_hook)
}

/// Host-only rollback execution invoked exclusively from `AgentHandle::undo_verified_mutation`.
pub(in crate::handle) fn execute_verified_rollback(
    store: Arc<RuntimeStore>,
    workspace_root: &Path,
    task_id: &str,
    target_wal_seq: u64,
) -> Result<RollbackReport, String> {
    let tid = TaskId::new(task_id).map_err(|e| e.to_string())?;
    let cas = CasStore::for_workspace(workspace_root, store)
        .map_err(|e| e.to_string())?;
    let executor = RollbackExecutor::new(cas);
    let plan = executor
        .plan_rollback(&tid, WalSeq::new(target_wal_seq))
        .map_err(|e| e.to_string())?;
    executor
        .execute_plan(&plan.plan_id)
        .map_err(|e| e.to_string())
}

/// Evaluates live 1-byte freshness for `record` against disk bytes and WAL,
/// marking the report `Stale` durably if the artifact was modified or deleted.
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
        Err(ReportBindingError::Io(err))
            if err.kind() == std::io::ErrorKind::NotFound =>
        {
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
        Err(_) => {
            if let Some(reason) = record.stale_reason.clone() {
                FreshnessVerdict::Stale {
                    report: record.clone(),
                    reason,
                }
            } else if record.is_fully_passed() {
                FreshnessVerdict::FreshPassed(record.clone())
            } else {
                FreshnessVerdict::FreshNotPassed(record.clone())
            }
        }
    }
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
        && let Ok(bytes) = std::fs::read(&slot_path)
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

/// Collects active rollback anchors for `record.task_id` (only when at least
/// one `Committed` WAL entry remains un-rolled-back).
pub(in crate::handle) fn collect_undo_targets_for_task(
    store: &RuntimeStore,
    task_id: &TaskId,
) -> Vec<VerifiedUndoTarget> {
    let Ok(entries) = store.list_mutation_wal(task_id) else {
        return Vec::new();
    };
    let committed: Vec<_> = entries
        .into_iter()
        .filter(|e| e.intent_state == WalIntentState::Committed)
        .collect();
    let Some(first_committed) = committed.first() else {
        return Vec::new();
    };
    let target_wal_seq = first_committed.wal_seq.as_u64().saturating_sub(1);
    let mut seen_paths: Vec<PathBuf> = Vec::new();
    let mut targets = Vec::new();
    for entry in committed.into_iter().rev() {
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

/// Helper timestamp in milliseconds for report persistence.
#[must_use]
pub(in crate::handle) fn now_ms_i64() -> i64 {
    i64::try_from(now_ms()).unwrap_or(i64::MAX)
}
