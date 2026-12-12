//! Boot-time crash-resumable rollback recovery, CAS garbage collection, and
//! passive SQLite WAL checkpointing wired into `AgentHandle` lifecycle paths.
//!
//! All disk and SQLite operations run outside `HostState` locks to preserve
//! strict lock ordering (`cas_io_lock -> sqlite conn`, never holding outer host
//! locks across I/O).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_agent_core::Engine;
use flowy_agent_store::{
    CasStore, DEFAULT_TOTAL_QUOTA_BYTES,
    DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES, RollbackExecutor, RuntimeStore,
    TaskId, lexical_path_is_under_root, normalize_lexical_abs_path,
};
use flowy_core::fs;

use super::mutation_guard::{
    evaluate_live_freshness, resolve_report_artifact_path,
};
use crate::handle::{HostState, lock};
use crate::local_path::{
    has_unc_or_device_prefix, is_link_or_unsafe_reparse, resolve_safe_local_dir,
};

const MAX_CAS_ANCESTOR_HOPS: usize = 16;

/// Resumes incomplete rollback plans left by a mid-rollback crash, reclaims
/// unreferenced CAS blobs across discovered workspace roots, and runs a
/// passive SQLite WAL checkpoint check if needed.
///
/// Never panics and never holds `HostState` mutexes across disk or SQLite I/O.
pub(in crate::handle) fn run_boot_recovery(state: &HostState, engine: &Engine) {
    let Some(rt_store) = state.work_pool.existing_runtime_store() else {
        return;
    };

    let session_roots = collect_session_workspace_roots(state, engine);
    let incomplete_tasks = match rt_store.list_incomplete_rollback_task_ids() {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                target: "flowy.storage",
                error = %err,
                "could not list incomplete rollback plans at boot"
            );
            Vec::new()
        }
    };

    let mut rollback_roots = Vec::new();
    for tid in &incomplete_tasks {
        if let Some(root) =
            resolve_workspace_root_for_task(&rt_store, tid, &session_roots)
        {
            rollback_roots.push(root);
        } else {
            tracing::warn!(
                target: "flowy.storage",
                task_id = %tid,
                "could not resolve workspace root for incomplete rollback plan at boot"
            );
        }
    }
    let unique_rollback_roots = dedupe_paths(rollback_roots);
    for ws_root in &unique_rollback_roots {
        let Some(safe_ws_root) = validate_existing_safe_workspace_root(ws_root)
        else {
            tracing::warn!(
                target: "flowy.storage",
                workspace = %ws_root.display(),
                "skipping non-existent or unsafe workspace root during boot rollback recovery"
            );
            continue;
        };
        let cas = match CasStore::for_workspace(
            &safe_ws_root,
            Arc::clone(&rt_store),
        ) {
            Ok(cas) => cas,
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    workspace = %safe_ws_root.display(),
                    error = %err,
                    "could not open CAS store to resume incomplete rollback plans"
                );
                continue;
            }
        };
        let executor = RollbackExecutor::new(cas);
        match executor.resume_incomplete_plans_report() {
            Ok(outcome) => {
                if !outcome.completed.is_empty() {
                    tracing::info!(
                        target: "flowy.storage",
                        workspace = %safe_ws_root.display(),
                        resumed_plans = outcome.completed.len(),
                        "resumed incomplete rollback plans at startup"
                    );
                }
                for task_id in outcome.affected_task_ids() {
                    refresh_resumed_task_verify_freshness(
                        &rt_store,
                        &safe_ws_root,
                        task_id,
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    workspace = %safe_ws_root.display(),
                    error = %err,
                    "incomplete rollback plan resumption encountered an error at startup"
                );
            }
        }
    }

    let mut gc_candidates = unique_rollback_roots;
    gc_candidates.extend(session_roots);
    gc_candidates.push(state.root.clone());
    extend_store_discovered_workspace_roots(&rt_store, &mut gc_candidates);

    let safe_cas_roots = collect_safe_cas_roots(gc_candidates);
    let regular_watermark = regular_gc_watermark(&rt_store);
    collect_cas_garbage_across_roots(
        &rt_store,
        &safe_cas_roots,
        regular_watermark,
    );

    checkpoint_runtime_wal_passive(&rt_store);
}

/// Collects in-memory session workspace roots and `state.root` without
/// performing any disk or SQLite I/O.
pub(in crate::handle) fn collect_host_workspace_roots(
    state: &HostState,
    engine: Option<&Engine>,
) -> Vec<PathBuf> {
    let mut roots = match engine {
        Some(eng) => collect_session_workspace_roots(state, eng),
        None => collect_live_workspace_roots(state),
    };
    roots.push(state.root.clone());
    dedupe_paths(roots)
}

/// Runs best-effort multi-workspace CAS garbage collection and passive SQLite
/// WAL checkpointing after a user-initiated rollback finishes (must be invoked
/// after releasing any workspace write lease and outer locks).
pub(in crate::handle) fn run_post_undo_housekeeping(
    rt_store: &Arc<RuntimeStore>,
    workspace_root: &Path,
    extra_workspace_roots: &[PathBuf],
) {
    let mut gc_candidates = Vec::with_capacity(extra_workspace_roots.len() + 1);
    gc_candidates.push(workspace_root.to_path_buf());
    gc_candidates.extend(extra_workspace_roots.iter().cloned());
    extend_store_discovered_workspace_roots(rt_store, &mut gc_candidates);

    let safe_cas_roots = collect_safe_cas_roots(gc_candidates);
    let watermark = regular_gc_watermark(rt_store);
    collect_cas_garbage_across_roots(rt_store, &safe_cas_roots, watermark);
    checkpoint_runtime_wal_passive(rt_store);
}

const fn regular_gc_watermark(rt_store: &RuntimeStore) -> u64 {
    DEFAULT_TOTAL_QUOTA_BYTES
        .saturating_sub(rt_store.config().security().rollback_reserve_bytes())
}

fn extend_store_discovered_workspace_roots(
    rt_store: &RuntimeStore,
    candidates: &mut Vec<PathBuf>,
) {
    if let Ok(scope_roots) = rt_store.list_fs_task_scope_roots() {
        candidates.extend(scope_roots);
    }
    if let Ok(wal_paths) = rt_store.list_distinct_wal_target_paths() {
        for target in wal_paths {
            if let Some(ws) = find_cas_workspace_ancestor(&target) {
                candidates.push(ws);
            }
        }
    }
}

fn collect_safe_cas_roots(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for ws_root in dedupe_paths(candidates) {
        if let Some(cas_dir) = existing_safe_cas_dir(&ws_root) {
            out.push(cas_dir);
        }
    }
    dedupe_paths(out)
}

fn collect_cas_garbage_across_roots(
    rt_store: &Arc<RuntimeStore>,
    safe_cas_roots: &[PathBuf],
    watermark: u64,
) {
    if safe_cas_roots.is_empty() {
        return;
    }
    match CasStore::collect_garbage_across_roots(
        rt_store,
        safe_cas_roots,
        watermark,
    ) {
        Ok(report) if report.unreferenced_reclaimed > 0 => {
            tracing::info!(
                target: "flowy.storage",
                cas_roots = safe_cas_roots.len(),
                reclaimed = report.unreferenced_reclaimed,
                reclaimed_bytes = report.reclaimed_bytes,
                retained_protected = report.retained_protected_objects,
                "reclaimed unreferenced CAS blobs across workspaces"
            );
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(
                target: "flowy.storage",
                cas_roots = safe_cas_roots.len(),
                error = %err,
                "multi-workspace CAS garbage collection failed"
            );
        }
    }
}

fn checkpoint_runtime_wal_passive(rt_store: &RuntimeStore) {
    match rt_store
        .checkpoint_passive_if_needed(DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES)
    {
        Ok(report) if report.executed => {
            tracing::debug!(
                target: "flowy.storage",
                busy = report.busy,
                log_frames = report.log_frames,
                checkpointed_frames = report.checkpointed_frames,
                "completed passive SQLite WAL checkpoint"
            );
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(
                target: "flowy.storage",
                error = %err,
                "passive SQLite WAL checkpoint failed"
            );
        }
    }
}

fn refresh_resumed_task_verify_freshness(
    rt_store: &RuntimeStore,
    workspace_root: &Path,
    task_id: &TaskId,
) {
    let Ok(records) = rt_store.list_verify_reports_for_task(task_id) else {
        return;
    };
    for record in records {
        if let Some(artifact_path) = resolve_report_artifact_path(
            rt_store,
            &record,
            Some(workspace_root),
            None,
        ) {
            let _ = evaluate_live_freshness(
                rt_store,
                Some(workspace_root),
                &record,
                &artifact_path,
            );
        }
    }
}

fn collect_live_workspace_roots(state: &HostState) -> Vec<PathBuf> {
    let guard = lock(&state.live);
    guard
        .values()
        .flat_map(|live| {
            live.workspace
                .as_ref()
                .map(|w| w.root.clone())
                .into_iter()
                .chain(live.session_workspace.as_ref().map(|w| w.root.clone()))
        })
        .collect()
}

fn collect_session_workspace_roots(
    state: &HostState,
    engine: &Engine,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for session in engine.sessions() {
        if let Some(ws) = session.workspace {
            roots.push(ws.root);
        }
    }
    roots.extend(collect_live_workspace_roots(state));
    dedupe_paths(roots)
}

fn resolve_workspace_root_for_task(
    rt_store: &RuntimeStore,
    task_id: &TaskId,
    session_roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Ok(Some(item)) = rt_store.get_work_item(task_id)
        && let Some(scope_id) = item.task_scope_id.as_ref()
        && let Ok(Some(scope)) = rt_store.get_task_scope(scope_id)
        && !scope.root_locator.trim().is_empty()
    {
        return Some(PathBuf::from(scope.root_locator));
    }
    if let Ok(entries) = rt_store.list_mutation_wal(task_id) {
        for entry in &entries {
            let target = Path::new(&entry.target_path);
            if let Some(ws) = find_cas_workspace_ancestor(target) {
                return Some(ws);
            }
            if let Some(matched) = session_roots.iter().find(|root| {
                lexical_path_is_under_root(
                    &entry.target_path,
                    &root.to_string_lossy(),
                )
            }) {
                return Some(matched.clone());
            }
        }
    }
    None
}

fn validate_existing_safe_workspace_root(ws_root: &Path) -> Option<PathBuf> {
    let raw = ws_root.to_string_lossy();
    if has_unc_or_device_prefix(&raw) {
        return None;
    }
    resolve_safe_local_dir(ws_root)
}

fn find_cas_workspace_ancestor(path: &Path) -> Option<PathBuf> {
    if has_unc_or_device_prefix(&path.to_string_lossy()) {
        return None;
    }
    let start = path.parent()?;
    for ancestor in start.ancestors().take(MAX_CAS_ANCESTOR_HOPS) {
        if existing_safe_cas_dir(ancestor).is_some() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn existing_safe_cas_dir(workspace_root: &Path) -> Option<PathBuf> {
    let safe_root = validate_existing_safe_workspace_root(workspace_root)?;
    let flowy_dir = safe_root.join(".flowy");
    let flowy_meta = fs::symlink_metadata(&flowy_dir).ok()?;
    if !flowy_meta.is_dir()
        || is_link_or_unsafe_reparse(&flowy_dir, &flowy_meta)
    {
        return None;
    }
    let cas_dir = flowy_dir.join("cas");
    let cas_meta = fs::symlink_metadata(&cas_dir).ok()?;
    (cas_meta.is_dir() && !is_link_or_unsafe_reparse(&cas_dir, &cas_meta))
        .then_some(cas_dir)
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        let Some(key) = normalize_lexical_abs_path(&path.to_string_lossy())
        else {
            continue;
        };
        if !key.starts_with("//") && seen.insert(key) {
            out.push(path);
        }
    }
    out
}
