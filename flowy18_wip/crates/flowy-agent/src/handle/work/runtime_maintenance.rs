//! Boot-time crash-resumable rollback recovery, unmutated `Prepared` tail
//! recovery, CAS garbage collection, and passive SQLite WAL checkpointing
//! wired into `AgentHandle` lifecycle paths.
//!
//! All disk and SQLite operations run outside `HostState` locks to preserve
//! strict lock ordering (`L1 <db>-writer.lock -> L2 <db>-cas.lock -> L3 sqlite
//! conn`, never holding outer host locks across I/O).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_agent_core::Engine;
use flowy_agent_store::{
    CasStore, DEFAULT_TOTAL_QUOTA_BYTES,
    DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES, RollbackExecutor, RuntimeStore,
    TaskId, TaskResourceKind, WriterExclusiveGuard,
    dedupe_existing_safe_cas_roots, find_innermost_safe_cas_dir,
    probe_existing_safe_cas_dir, probe_existing_safe_workspace_cas_dir,
    same_physical_dir,
};

use super::mutation_guard::{
    evaluate_live_freshness, resolve_report_artifact_path,
};
use crate::handle::{HostState, lock};
use crate::local_path::has_unc_or_device_prefix;

/// Runs boot-time crash recovery, CAS GC, and passive SQLite WAL checkpointing
/// under a caller-held exclusive [`WriterExclusiveGuard`].
///
/// Discovers existing safe CAS roots read-only while already holding exclusive
/// `<db>-writer.lock`, reconciles orphaned `work_queue` `running` rows, resumes
/// incomplete rollback plans (refreshing verification freshness for affected
/// tasks), recovers provably unmutated v5 `Prepared` WAL tails, reclaims
/// unreferenced CAS blobs across all discovered roots, releases the exclusive
/// writer lock, and runs a passive SQLite WAL checkpoint if needed.
///
/// Never panics and never holds `HostState` mutexes across disk or SQLite I/O.
pub(in crate::handle) fn run_boot_recovery_with_guard(
    state: &HostState,
    engine: &Engine,
    queued_acceptance_ids: &BTreeSet<String>,
    exclusive_guard: WriterExclusiveGuard,
) {
    let rt_store = match state.work_pool.existing_runtime_store() {
        Ok(Some(store)) => store,
        Ok(None) => {
            drop(exclusive_guard);
            return;
        }
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                error = %err,
                "boot recovery skipped fail-closed because runtime store could not be opened"
            );
            state.report_storage_error();
            drop(exclusive_guard);
            return;
        }
    };

    // Phase 1 (under caller-held exclusive `<db>-writer.lock`): read-only
    // OS-native root discovery (zero create_dir_all).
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

    let mut raw_rollback_cas_roots = Vec::new();
    for tid in &incomplete_tasks {
        if let Some(cas_dir) = resolve_cas_root_for_task(&rt_store, tid) {
            raw_rollback_cas_roots.push(cas_dir);
        } else {
            tracing::warn!(
                target: "flowy.storage",
                task_id = %tid,
                "preserving incomplete rollback plan fail-closed: workspace/CAS root could not be uniquely verified at boot"
            );
        }
    }
    let unique_rollback_cas_roots =
        dedupe_existing_safe_cas_roots(&raw_rollback_cas_roots);

    let mut workspace_candidates = session_roots;
    workspace_candidates.push(state.root.clone());
    let direct_cas_candidates: Vec<PathBuf> = unique_rollback_cas_roots
        .iter()
        .map(|(dir, _)| dir.clone())
        .collect();
    let discovered_cas_roots = discover_safe_cas_roots(
        &rt_store,
        workspace_candidates,
        direct_cas_candidates,
    );

    // Phase 2: clear orphaned SQLite `claimed`/`running` Work rows now that no
    // compliant peer process holds `<db>-writer.lock`, preserving unknown
    // external effects, frozen/stopped scopes, assignments, and terminal rows.
    match flowy_agent_core::AcceptanceQueue::new(state.root.clone()).all() {
        Ok(receipts) => {
            let (_, needs_verification_ids) =
                super::WorkPoolCoordinator::classify_receipts_for_orphan_reconcile(
                    &receipts,
                    &BTreeSet::new(),
                );
            match state
                .work_pool
                .reconcile_orphaned_running_rows_with_verification(
                    queued_acceptance_ids,
                    &needs_verification_ids,
                ) {
                Ok(reconciled) if reconciled > 0 => {
                    tracing::info!(
                        target: "flowy.storage",
                        reconciled,
                        "reconciled orphaned running work rows at boot"
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        target: "flowy.storage",
                        error = %err,
                        "failed to reconcile orphaned running work rows at boot"
                    );
                    state.report_storage_error();
                }
            }
        }
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                error = %err,
                "skipping boot orphan work reconciliation fail-closed: failed to read acceptance receipts"
            );
            state.report_storage_error();
        }
    }

    // Phase 3: resume incomplete rollback plans per uniquely verified CAS root
    // without recreating any missing directory, and sync verification freshness.
    for (cas_dir, _) in &unique_rollback_cas_roots {
        let cas = match CasStore::open_existing(
            cas_dir.clone(),
            Arc::clone(&rt_store),
        ) {
            Ok(cas) => cas,
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    cas_root = %cas_dir.display(),
                    error = %err,
                    "skipping missing or unsafe CAS root while resuming incomplete rollback plans"
                );
                continue;
            }
        };
        let ws_root_for_verify = cas.workspace_root().map(Path::to_path_buf);
        let executor = RollbackExecutor::new(cas);
        match executor
            .resume_incomplete_plans_report_with_guard(&exclusive_guard)
        {
            Ok(outcome) => {
                if !outcome.completed.is_empty() {
                    tracing::info!(
                        target: "flowy.storage",
                        cas_root = %cas_dir.display(),
                        resumed_plans = outcome.completed.len(),
                        "resumed incomplete rollback plans at startup"
                    );
                }
                for task_id in outcome.affected_task_ids() {
                    refresh_resumed_task_verify_freshness(
                        &rt_store,
                        ws_root_for_verify.as_deref(),
                        task_id,
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    cas_root = %cas_dir.display(),
                    error = %err,
                    "incomplete rollback plan resumption encountered an error at startup"
                );
            }
        }
    }

    // Phase 5: recover provably unmutated v5 tail `Prepared` mutations across
    // every discovered existing safe CAS root (never overwriting target files).
    for (cas_dir, _) in &discovered_cas_roots {
        let cas = match CasStore::open_existing(
            cas_dir.clone(),
            Arc::clone(&rt_store),
        ) {
            Ok(cas) => cas,
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    cas_root = %cas_dir.display(),
                    error = %err,
                    "skipping missing or unsafe CAS root during prepared mutation recovery"
                );
                continue;
            }
        };
        let executor = RollbackExecutor::new(cas);
        match executor.recover_unmutated_prepared_mutations(&exclusive_guard) {
            Ok(report) => {
                if report.recovered > 0
                    || report.errors > 0
                    || report.skipped_disk_drifted > 0
                    || report.skipped_unproven_protocol > 0
                {
                    tracing::info!(
                        target: "flowy.storage",
                        cas_root = %cas_dir.display(),
                        recovered = report.recovered,
                        skipped_disk_drifted = report.skipped_disk_drifted,
                        skipped_unproven_protocol = report.skipped_unproven_protocol,
                        skipped_non_tail_or_busy = report.skipped_non_tail_or_busy,
                        skipped_missing_or_unverifiable = report.skipped_missing_or_unverifiable,
                        skipped_raced = report.skipped_raced,
                        errors = report.errors,
                        "completed boot recovery of unmutated prepared WAL entries"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    target: "flowy.storage",
                    cas_root = %cas_dir.display(),
                    error = %err,
                    "boot recovery of unmutated prepared WAL entries failed"
                );
            }
        }
    }

    // Phase 6: cross-root CAS GC under exclusive boot recovery guard, then
    // release the guard before running passive SQLite WAL checkpointing.
    let cas_root_paths: Vec<PathBuf> = discovered_cas_roots
        .into_iter()
        .map(|(dir, _)| dir)
        .collect();
    let regular_watermark = regular_gc_watermark(&rt_store);
    collect_cas_garbage_across_roots(
        &rt_store,
        &cas_root_paths,
        regular_watermark,
    );

    drop(exclusive_guard);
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
    roots
}

/// Runs best-effort multi-workspace CAS garbage collection and passive SQLite
/// WAL checkpointing after a user-initiated rollback finishes (must be invoked
/// after releasing any workspace write lease and outer writer lock).
///
/// Reuses read-only OS-native CAS root discovery without invoking boot-wide
/// `Prepared` auto-recovery.
pub(in crate::handle) fn run_post_undo_housekeeping(
    rt_store: &Arc<RuntimeStore>,
    workspace_root: &Path,
    extra_workspace_roots: &[PathBuf],
) {
    let mut workspace_candidates =
        Vec::with_capacity(extra_workspace_roots.len() + 1);
    workspace_candidates.push(workspace_root.to_path_buf());
    workspace_candidates.extend(extra_workspace_roots.iter().cloned());

    let discovered_cas_roots =
        discover_safe_cas_roots(rt_store, workspace_candidates, Vec::new());
    let cas_root_paths: Vec<PathBuf> = discovered_cas_roots
        .into_iter()
        .map(|(dir, _)| dir)
        .collect();
    let watermark = regular_gc_watermark(rt_store);
    collect_cas_garbage_across_roots(rt_store, &cas_root_paths, watermark);
    checkpoint_runtime_wal_passive(rt_store);
}

const fn regular_gc_watermark(rt_store: &RuntimeStore) -> u64 {
    DEFAULT_TOTAL_QUOTA_BYTES
        .saturating_sub(rt_store.config().security().rollback_reserve_bytes())
}

/// Read-only OS-native CAS root discovery across all 6 authoritative sources.
///
/// Sources: task scopes, sessions, host root, `cas_object_roots`,
/// `wal_rollback_pins`, and `mutation_wal` innermost `.flowy/cas` ancestors.
/// Strictly separates workspace roots (which require `.flowy/cas`) from direct
/// CAS directory paths (never double-joining `.flowy/cas`) and never calls
/// `create_dir_all`.
fn discover_safe_cas_roots(
    rt_store: &RuntimeStore,
    mut workspace_candidates: Vec<PathBuf>,
    mut direct_cas_candidates: Vec<PathBuf>,
) -> Vec<(PathBuf, String)> {
    if let Ok(scope_roots) = rt_store.list_fs_task_scope_roots() {
        workspace_candidates.extend(scope_roots);
    }
    if let Ok(cas_roots) = rt_store.list_cas_object_root_paths() {
        direct_cas_candidates.extend(cas_roots);
    }
    if let Ok(pin_roots) = rt_store.list_wal_rollback_pin_roots() {
        direct_cas_candidates.extend(pin_roots);
    }
    if let Ok(wal_paths) = rt_store.list_distinct_wal_target_paths() {
        for target in wal_paths {
            if !has_unc_or_device_prefix(&target.to_string_lossy())
                && let Some((cas_dir, _)) = find_innermost_safe_cas_dir(&target)
            {
                direct_cas_candidates.push(cas_dir);
            }
        }
    }

    let mut raw_cas_dirs = Vec::with_capacity(
        workspace_candidates.len() + direct_cas_candidates.len(),
    );
    for ws_root in workspace_candidates {
        if has_unc_or_device_prefix(&ws_root.to_string_lossy()) {
            continue;
        }
        if let Some((cas_dir, _)) =
            probe_existing_safe_workspace_cas_dir(&ws_root)
        {
            raw_cas_dirs.push(cas_dir);
        }
    }
    for cas_dir in direct_cas_candidates {
        if has_unc_or_device_prefix(&cas_dir.to_string_lossy()) {
            continue;
        }
        if let Some((clean_dir, _)) = probe_existing_safe_cas_dir(&cas_dir) {
            raw_cas_dirs.push(clean_dir);
        }
    }

    dedupe_existing_safe_cas_roots(&raw_cas_dirs)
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
    workspace_root: Option<&Path>,
    task_id: &TaskId,
) {
    let Ok(records) = rt_store.list_verify_reports_for_task(task_id) else {
        return;
    };
    for record in records {
        if let Some(artifact_path) = resolve_report_artifact_path(
            rt_store,
            &record,
            workspace_root,
            None,
        ) {
            let _ = evaluate_live_freshness(
                rt_store,
                workspace_root,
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
    roots
}

fn merge_agreed_cas_root(
    agreed: &mut Option<(PathBuf, String)>,
    candidate: Option<(PathBuf, String)>,
) -> bool {
    let Some((dir, key)) = candidate else {
        return false;
    };
    match agreed {
        None => {
            *agreed = Some((dir, key));
            true
        }
        Some((prev_dir, prev_key)) => {
            *prev_key == key && same_physical_dir(prev_dir, &dir)
        }
    }
}

/// Resolves the single OS-verified existing safe CAS directory for `task_id`
/// across `task_scopes`, `wal_rollback_pins`, and `mutation_wal` targets.
///
/// Fails closed (`None`) whenever any present source is unsafe/missing, read
/// queries fail, or sources disagree, never guessing by picking the first path
/// and never falling through an incomplete/unsafe inner `.flowy` directory to a
/// parent workspace.
fn resolve_cas_root_for_task(
    rt_store: &RuntimeStore,
    task_id: &TaskId,
) -> Option<PathBuf> {
    let mut agreed: Option<(PathBuf, String)> = None;

    if let Some(item) = rt_store.get_work_item(task_id).ok()?
        && let Some(scope_id) = item.task_scope_id.as_ref()
    {
        let scope = rt_store.get_task_scope(scope_id).ok()??;
        if scope.task_id != *task_id {
            return None;
        }
        if scope.resource_kind == TaskResourceKind::Fs {
            let trimmed = scope.root_locator.trim();
            if trimmed.is_empty() || has_unc_or_device_prefix(trimmed) {
                return None;
            }
            let probed =
                probe_existing_safe_workspace_cas_dir(Path::new(trimmed));
            if !merge_agreed_cas_root(&mut agreed, probed) {
                return None;
            }
        }
    }

    for scope in rt_store.list_task_scopes_for_task(task_id).ok()? {
        if scope.resource_kind == TaskResourceKind::Fs {
            let trimmed = scope.root_locator.trim();
            if trimmed.is_empty() || has_unc_or_device_prefix(trimmed) {
                return None;
            }
            let probed =
                probe_existing_safe_workspace_cas_dir(Path::new(trimmed));
            if !merge_agreed_cas_root(&mut agreed, probed) {
                return None;
            }
        }
    }

    let voucher_roots = rt_store.list_task_wal_pin_roots(task_id).ok()?;
    for voucher_root in &voucher_roots {
        if has_unc_or_device_prefix(&voucher_root.to_string_lossy()) {
            return None;
        }
        let probed = probe_existing_safe_cas_dir(voucher_root);
        if !merge_agreed_cas_root(&mut agreed, probed) {
            return None;
        }
    }

    let entries = rt_store.list_mutation_wal(task_id).ok()?;
    for entry in &entries {
        if has_unc_or_device_prefix(&entry.target_path) {
            return None;
        }
        let target = Path::new(&entry.target_path);
        if let Some(found) = find_innermost_safe_cas_dir(target)
            && !merge_agreed_cas_root(&mut agreed, Some(found))
        {
            return None;
        }
    }

    agreed.map(|(dir, _)| dir)
}
