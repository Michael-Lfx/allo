//! Homogeneous background Work pool coordinator backed by Wave 0 `RuntimeStore`.
//!
//! Enforces the hard 4-slot concurrency cap (`MAX_WORK_SLOTS`), `<15%` available
//! memory pressure throttling, 16-task bounded SQLite `work_queue`, 3-tier
//! lifecycle decoupling (persistent pool -> per-task `ScopedBusinessWrite` ->
//! P0 clean context teardown), and host-only terminal `done` verification gate.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_store::{
    BootId, DEFAULT_MAX_QUEUED_WORK, DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES,
    HostImmutableConfig, MAX_WORK_SLOTS, RuntimeStore, ScopedBusinessWrite,
    StoreError, StoreResult, TaskId, TaskScopeId, VerificationPolicyTable,
    WorkQueueStatus, WorkSlotId,
};

use super::memory_probe::HostMemoryPressureProbe;
pub(in crate::handle) use super::memory_probe::MemoryPressureProbe;
#[cfg(any(test, feature = "test-support"))]
use super::memory_probe::StaticHealthyMemoryProbe;
#[cfg(test)]
pub(super) use super::memory_probe::parse_linux_meminfo_available_percent;
use crate::handle::approval_gate::TurnBoundaryPolicy;

use crate::handle::guards::resolve_deepest_ancestor;
use crate::handle::{HostState, lock, now_ms};

/// Hard concurrency ceiling for homogeneous background Work slots (`4`).
pub(in crate::handle) const WORK_POOL_MAX_SLOTS: usize =
    MAX_WORK_SLOTS as usize;

/// Available physical memory threshold below which Work concurrency throttles.
pub(in crate::handle) const MEMORY_PRESSURE_THRESHOLD_PERCENT: u8 = 15;

/// Severe physical memory threshold below which Work concurrency serializes to 1.
const SEVERE_MEMORY_PRESSURE_PERCENT: u8 = 8;

/// Computes effective background Work concurrency after clamping to
/// `MAX_WORK_SLOTS` (`4`) and applying `< 15%` memory pressure throttling.
#[must_use]
pub(in crate::handle) fn effective_concurrency_for_pressure(
    configured_limit: usize,
    available_memory_percent: Option<u8>,
) -> usize {
    let capped = configured_limit.clamp(1, WORK_POOL_MAX_SLOTS);
    match available_memory_percent {
        Some(pct) if pct < SEVERE_MEMORY_PRESSURE_PERCENT => 1,
        Some(pct) if pct < MEMORY_PRESSURE_THRESHOLD_PERCENT => {
            capped.clamp(1, 2)
        }
        _ => capped,
    }
}

/// Returns `true` for Office formats requiring deterministic host verification
/// (`.xlsx`, `.docx`, `.pptx`, case-insensitive).
#[must_use]
pub(in crate::handle) fn is_deterministic_office_extension(
    path: &Path,
) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("xlsx")
                || ext.eq_ignore_ascii_case("docx")
                || ext.eq_ignore_ascii_case("pptx")
        })
}

/// Evaluates whether the host state machine may transition a Work into terminal
/// `Completed` (`done`), delegating strictly to the unified [`crate::delivery::HostDoneVerdict`]
/// and ignoring any model self-report.
#[must_use]
pub(in crate::handle) fn evaluate_host_terminal_done(
    mutated_files: &[PathBuf],
    bound_freshness: Option<crate::verify::report_binding::FreshnessVerdict>,
    legacy_verified_ok: bool,
    has_office_mutation: bool,
    policy: VerificationPolicyTable,
) -> crate::delivery::HostDoneVerdict {
    use crate::delivery::{
        BlockReason, EXEMPT_NO_VERIFIER_V0, HostDoneVerdict,
    };
    use crate::verify::four_state_engine::EXEMPT_NO_BUSINESS_MUTATIONS;
    use crate::verify::report_binding::FreshnessVerdict;

    if mutated_files.is_empty() {
        return HostDoneVerdict::DoneExempt {
            reason: EXEMPT_NO_BUSINESS_MUTATIONS,
        };
    }
    if policy.allow_self_report_pass() {
        return HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        };
    }
    if let Some(freshness) = bound_freshness {
        return match freshness {
            FreshnessVerdict::Stale { report, reason } => {
                HostDoneVerdict::BlockedStale { report, reason }
            }
            FreshnessVerdict::FreshNotPassed(report) => {
                HostDoneVerdict::Blocked {
                    reason: BlockReason::VerificationFailed,
                    report: Some(report),
                }
            }
            FreshnessVerdict::FreshPassed(report) => {
                if legacy_verified_ok {
                    HostDoneVerdict::DoneVerified { report }
                } else {
                    HostDoneVerdict::Blocked {
                        reason: BlockReason::VerificationFailed,
                        report: Some(report),
                    }
                }
            }
        };
    }
    if has_office_mutation {
        if legacy_verified_ok {
            HostDoneVerdict::DoneExempt {
                reason: "verified_via_host_delivery_commit",
            }
        } else {
            HostDoneVerdict::Blocked {
                reason: BlockReason::MissingReport,
                report: None,
            }
        }
    } else if legacy_verified_ok {
        HostDoneVerdict::DoneExempt {
            reason: EXEMPT_NO_VERIFIER_V0,
        }
    } else {
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveSlotEntry {
    task_id: String,
    #[cfg(test)]
    session_id: String,
    #[cfg(test)]
    workspace_root: Option<PathBuf>,
}

/// Persistent 4-slot homogeneous Work pool & Wave 0 `SQLite` `work_queue`
/// coordinator.
///
/// Lock ordering: all internal mutexes (`store`, `slots`, `memory_probe`) are
/// strictly leaf locks and are never nested with each other or with host locks.
pub(in crate::handle) struct WorkPoolCoordinator {
    root: PathBuf,
    store: Mutex<Option<Arc<RuntimeStore>>>,
    slots: Mutex<[Option<ActiveSlotEntry>; WORK_POOL_MAX_SLOTS]>,
    memory_probe: Mutex<Arc<dyn MemoryPressureProbe>>,
    last_enqueue_ts_ms: std::sync::atomic::AtomicI64,
    teardown_count: std::sync::atomic::AtomicU64,
    boot_recovery_deferred: std::sync::atomic::AtomicBool,
}

impl fmt::Debug for WorkPoolCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkPoolCoordinator")
            .field("root", &self.root)
            .field("active_slots", &self.active_slot_count())
            .finish_non_exhaustive()
    }
}

/// RAII lease binding one occupied `WorkSlotId` and its per-task [`ScopedBusinessWrite`].
pub(in crate::handle) struct WorkSlotLease {
    pool: Arc<WorkPoolCoordinator>,
    slot: WorkSlotId,
    task_id: String,
    in_store: bool,
    business_write: Option<ScopedBusinessWrite>,
    default_drop_status: WorkQueueStatus,
    settled: bool,
}

impl fmt::Debug for WorkSlotLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkSlotLease")
            .field("slot", &self.slot)
            .field("task_id", &self.task_id)
            .field("settled", &self.settled)
            .finish_non_exhaustive()
    }
}

impl WorkSlotLease {
    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) const fn slot(&self) -> WorkSlotId {
        self.slot
    }

    #[must_use]
    pub(in crate::handle) const fn business_write(
        &self,
    ) -> Option<&ScopedBusinessWrite> {
        self.business_write.as_ref()
    }

    pub(in crate::handle) fn activate_assignment(
        &mut self,
        scope: &flowy_agent_store::RouterTaskScope,
        row: &flowy_agent_store::RouterAssignment,
        attempt_id: &str,
        submission_id: &str,
    ) -> Result<(), &'static str> {
        if self.settled
            || self.in_store
            || row.receipt_id.as_ref() != Some(&self.task_id)
        {
            return Err("notice.target_changed_reselect");
        }
        self.pool
            .runtime_store()?
            .claim_assignment(
                scope,
                row,
                &flowy_agent_store::AssignmentAttempt {
                    attempt_id: attempt_id.to_owned(),
                    submission_id: submission_id.to_owned(),
                    slot: self.slot,
                    now_ms: current_timestamp_i64(),
                },
            )
            .map_err(|_| "notice.agent_busy")?;
        self.in_store = true;
        Ok(())
    }

    pub(in crate::handle) const fn mark_started(&mut self) {
        self.default_drop_status = WorkQueueStatus::Failed;
    }

    /// Revokes `ScopedBusinessWrite` immediately after turn execution while
    /// keeping the in-memory slot reserved until SQLite settles out of `Running`.
    pub(in crate::handle) fn revoke_business_write(&mut self) {
        drop(self.business_write.take());
    }

    /// Returns `(task_id, in_store)` while this lease is still unsettled so the
    /// caller can settle SQLite inside `spawn_blocking` before releasing the slot.
    #[must_use]
    pub(in crate::handle) fn sqlite_target(&self) -> Option<(String, bool)> {
        (!self.settled).then(|| (self.task_id.clone(), self.in_store))
    }

    /// Releases the in-memory slot AFTER SQLite `work_queue` settlement completes.
    pub(in crate::handle) fn release_slot_after_sqlite_settled(&mut self) {
        if self.settled {
            return;
        }
        self.settled = true;
        drop(self.business_write.take());
        self.pool.release_slot_entry(self.slot, &self.task_id);
    }

    /// Drops `ScopedBusinessWrite`, settles SQLite out of `Running` FIRST, and
    /// THEN frees the in-memory slot so no concurrent claim can collide on the
    /// same `assigned_slot`.
    pub(in crate::handle) fn settle(&mut self, status: WorkQueueStatus) {
        if self.settled {
            return;
        }
        self.settled = true;
        drop(self.business_write.take());
        if self.in_store {
            self.pool.settle_task_status(&self.task_id, status);
        }
        self.pool.release_slot_entry(self.slot, &self.task_id);
    }
}

impl Drop for WorkSlotLease {
    fn drop(&mut self) {
        self.settle(self.default_drop_status);
    }
}

impl WorkPoolCoordinator {
    fn from_store(root: PathBuf, store: Option<Arc<RuntimeStore>>) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        let default_probe: Arc<dyn MemoryPressureProbe> =
            Arc::new(StaticHealthyMemoryProbe);
        #[cfg(not(any(test, feature = "test-support")))]
        let default_probe: Arc<dyn MemoryPressureProbe> =
            Arc::new(HostMemoryPressureProbe);
        Self {
            root,
            store: Mutex::new(store),
            slots: Mutex::new(std::array::from_fn(|_| None)),
            memory_probe: Mutex::new(default_probe),
            last_enqueue_ts_ms: std::sync::atomic::AtomicI64::new(0),
            teardown_count: std::sync::atomic::AtomicU64::new(0),
            boot_recovery_deferred: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(in crate::handle) fn mark_boot_recovery_deferred(&self) {
        self.boot_recovery_deferred
            .store(true, std::sync::atomic::Ordering::Release);
    }

    #[must_use]
    pub(in crate::handle) fn is_boot_recovery_deferred(&self) -> bool {
        self.boot_recovery_deferred
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::handle) fn clear_boot_recovery_deferred(&self) {
        self.boot_recovery_deferred
            .store(false, std::sync::atomic::Ordering::Release);
    }

    fn next_enqueue_timestamp_ms(&self) -> i64 {
        let now = current_timestamp_i64();
        self.last_enqueue_ts_ms
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |prev| Some(now.max(prev.saturating_add(1))),
            )
            .map_or(now, |prev| now.max(prev.saturating_add(1)))
    }

    #[must_use]
    pub(in crate::handle) fn new(root: PathBuf) -> Self {
        Self::from_store(root, None)
    }

    #[cfg(test)]
    pub(in crate::handle) fn new_in_memory(root: PathBuf) -> StoreResult<Self> {
        let store = Arc::new(RuntimeStore::open_in_memory(
            BootId::generate(),
            HostImmutableConfig::default(),
        )?);
        Ok(Self::from_store(root, Some(store)))
    }

    #[cfg(test)]
    pub(in crate::handle) fn set_memory_probe(
        &self,
        probe: Arc<dyn MemoryPressureProbe>,
    ) {
        *lock(&self.memory_probe) = probe;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::handle) fn use_host_memory_probe(&self) {
        *lock(&self.memory_probe) = Arc::new(HostMemoryPressureProbe);
    }

    /// Lazily opens or returns the persistent Wave 0 `RuntimeStore` (`runtime.sqlite`).
    ///
    /// Serialized behind `self.store` so only one thread can ever invoke
    /// `RuntimeStore::open` with a fresh `BootId` per coordinator instance.
    pub(in crate::handle) fn ensure_store(
        &self,
    ) -> StoreResult<Arc<RuntimeStore>> {
        let mut guard = lock(&self.store);
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let db_path = self.root.join("runtime.sqlite");
        let opened = Arc::new(RuntimeStore::open(
            &db_path,
            BootId::generate(),
            HostImmutableConfig::default(),
        )?);
        *guard = Some(Arc::clone(&opened));
        drop(guard);
        Ok(opened)
    }

    /// Returns the single shared `Arc<RuntimeStore>` across `AgentHandle`,
    /// lazily opening `<root>/runtime.sqlite` once with a single `BootId`.
    pub(in crate::handle) fn runtime_store(
        &self,
    ) -> Result<Arc<RuntimeStore>, &'static str> {
        self.ensure_store()
            .map_err(|_| "notice.session_storage_failed")
    }

    /// Returns the shared `Arc<RuntimeStore>` if already initialized or present
    /// on disk without eagerly creating a brand-new database file.
    pub(in crate::handle) fn existing_runtime_store(
        &self,
    ) -> Option<Arc<RuntimeStore>> {
        self.existing_store()
    }

    /// Effective concurrency ceiling after applying the hard cap (`4`) and
    /// `< 15%` memory pressure throttling.
    #[must_use]
    pub(in crate::handle) fn effective_concurrency_limit(
        &self,
        configured_limit: usize,
    ) -> usize {
        let probe = Arc::clone(&lock(&self.memory_probe));
        let avail_pct = probe.available_memory_percent();
        effective_concurrency_for_pressure(configured_limit, avail_pct)
    }

    #[must_use]
    pub(in crate::handle) fn active_slot_count(&self) -> usize {
        lock(&self.slots).iter().filter(|s| s.is_some()).count()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn pending_queued_count(&self) -> usize {
        self.ensure_store()
            .and_then(|store| store.pending_work_count())
            .unwrap_or(0)
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn active_slot_assignments(
        &self,
    ) -> Vec<(u8, String, String, Option<PathBuf>)> {
        lock(&self.slots)
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.as_ref().map(|entry| {
                    (
                        idx as u8,
                        entry.task_id.clone(),
                        entry.session_id.clone(),
                        entry.workspace_root.clone(),
                    )
                })
            })
            .collect()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn teardown_count(&self) -> u64 {
        self.teardown_count
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::handle) fn ensure_queue_capacity(&self) -> StoreResult<()> {
        if self.ensure_store()?.pending_work_count()? >= DEFAULT_MAX_QUEUED_WORK
        {
            return Err(StoreError::QueueFull {
                limit: DEFAULT_MAX_QUEUED_WORK,
            });
        }
        Ok(())
    }

    /// Enqueues a background Work task into Wave 0 SQLite `work_queue` (bounded
    /// at 16 queued items) and registers its `TaskScopeRecord` when bound.
    pub(in crate::handle) fn enqueue_task(
        &self,
        task_id: &str,
        session_id: &str,
        workspace_root: Option<&Path>,
        payload_json: String,
    ) -> StoreResult<()> {
        let store = self.ensure_store()?;
        super::work_queue_sync::enqueue_task_in_store(
            &store,
            task_id,
            session_id,
            workspace_root,
            payload_json,
            self.next_enqueue_timestamp_ms(),
            current_timestamp_i64(),
        )
    }

    pub(in crate::handle) fn bind_assignment(
        &self,
        scope: &flowy_agent_store::RouterTaskScope,
        row: &flowy_agent_store::RouterAssignment,
        receipt_id: &str,
        workspace_root: Option<&Path>,
        payload: String,
        requirements: &str,
    ) -> StoreResult<flowy_agent_store::RouterAssignment> {
        let worker = row
            .work_id
            .as_deref()
            .ok_or(flowy_agent_store::StoreError::RouterTaskConflict)?;
        let (item, resource) = super::work_queue_sync::queue_records(
            receipt_id,
            worker,
            workspace_root,
            payload,
            self.next_enqueue_timestamp_ms(),
            current_timestamp_i64(),
        )?;
        self.ensure_store()?.bind_assignment(
            scope,
            row,
            &item,
            resource.as_ref(),
            requirements,
        )
    }

    pub(in crate::handle) fn claim_slot_for_task(
        self: &Arc<Self>,
        task_id: &str,
        #[cfg_attr(
            not(test),
            expect(
                unused_variables,
                reason = "session_id is stored on ActiveSlotEntry only under #[cfg(test)]"
            )
        )]
        session_id: &str,
        workspace_root: Option<&Path>,
        mount_business_write: bool,
        configured_limit: usize,
    ) -> Result<Option<WorkSlotLease>, &'static str> {
        // If boot-time recovery deferred on transient `<db>-writer.lock`
        // contention, try a synchronous non-blocking exclusive reconcile before
        // claiming a slot so an orphaned SQLite `running` row cannot poison slot 0.
        if self.is_boot_recovery_deferred()
            && let Some(store) = self.existing_store()
            && let Ok(Some(guard)) = store.try_lock_writer_exclusive()
        {
            let queued_ids: std::collections::BTreeSet<String> =
                flowy_agent_core::AcceptanceQueue::new(self.root.clone())
                    .all()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| {
                        r.completed_at_ms.is_none()
                            && !r.cancelled
                            && !r.dead
                            && !r.needs_verification
                    })
                    .map(|r| r.id)
                    .collect();
            let _ = self.reconcile_orphaned_running_rows(&queued_ids);
            drop(guard);
        }
        let effective_limit =
            self.effective_concurrency_limit(configured_limit);
        let canonical_ws = workspace_root.map(canonicalize_capability_root);
        let business_write = if mount_business_write {
            let root = canonical_ws
                .as_ref()
                .ok_or("project.folder_unavailable")?
                .clone();
            Some(issue_task_business_write(task_id, root)?)
        } else {
            None
        };
        let reserved_slot = {
            let mut guard = lock(&self.slots);
            let occupied = guard.iter().filter(|s| s.is_some()).count();
            let chosen = if occupied < effective_limit {
                guard.iter().position(Option::is_none).map(|idx| {
                    guard[idx] = Some(ActiveSlotEntry {
                        task_id: task_id.to_owned(),
                        #[cfg(test)]
                        session_id: session_id.to_owned(),
                        #[cfg(test)]
                        workspace_root: canonical_ws.clone(),
                    });
                    idx as u8
                })
            } else {
                None
            };
            drop(guard);
            chosen
        };
        let Some(slot) =
            reserved_slot.and_then(|idx| WorkSlotId::new(idx).ok())
        else {
            drop(business_write);
            return Ok(None);
        };
        // A plan lease is provisional until the exact attempt is authorized
        // just before engine start, after workspace and route admission.
        let in_store = !task_id.starts_with("assignment-accepted-")
            && self.try_mark_sqlite_running(task_id, slot);
        Ok(Some(WorkSlotLease {
            pool: Arc::clone(self),
            slot,
            task_id: task_id.to_owned(),
            in_store,
            business_write,
            default_drop_status: WorkQueueStatus::Queued,
            settled: false,
        }))
    }

    fn existing_store(&self) -> Option<Arc<RuntimeStore>> {
        let cached = lock(&self.store).clone();
        if cached.is_some() {
            return cached;
        }
        flowy_core::fs::exists(self.root.join("runtime.sqlite"))
            .unwrap_or(false)
            .then(|| self.ensure_store().ok())
            .flatten()
    }

    fn existing_task(
        &self,
        task_id: &str,
    ) -> Option<(Arc<RuntimeStore>, TaskId)> {
        Some((self.existing_store()?, TaskId::new(task_id).ok()?))
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn task_status_for_test(
        &self,
        task_id: &str,
    ) -> Option<WorkQueueStatus> {
        let (store, tid) = self.existing_task(task_id)?;
        store.get_work_item(&tid).ok().flatten().map(|i| i.status)
    }

    /// Returns `true` iff `task_id` is currently stored as `Queued` in SQLite.
    #[must_use]
    pub(in crate::handle) fn is_task_queued(&self, task_id: &str) -> bool {
        self.existing_task(task_id).is_some_and(|(store, tid)| {
            super::work_queue_sync::is_task_queued_in_store(&store, &tid)
        })
    }

    fn try_mark_sqlite_running(&self, task_id: &str, slot: WorkSlotId) -> bool {
        self.existing_task(task_id).is_some_and(|(store, tid)| {
            super::work_queue_sync::claim_target_work_in_tx(
                &store,
                &tid,
                slot,
                current_timestamp_i64(),
            )
        })
    }

    fn release_slot_entry(&self, slot: WorkSlotId, task_id: &str) {
        let mut guard = lock(&self.slots);
        let idx = usize::from(slot.as_u8());
        if guard
            .get(idx)
            .and_then(Option::as_ref)
            .is_some_and(|entry| entry.task_id == task_id)
        {
            guard[idx] = None;
        }
    }

    pub(in crate::handle) fn settle_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        if let Some((store, tid)) = self.existing_task(task_id) {
            super::work_queue_sync::settle_work_status_in_store(
                &store,
                &tid,
                status,
                current_timestamp_i64(),
            );
            let _ = store.checkpoint_passive_if_needed(
                DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES,
            );
        }
    }

    pub(in crate::handle) fn reconcile_non_terminal_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        if let Some((store, tid)) = self.existing_task(task_id) {
            super::work_queue_sync::reconcile_non_terminal_status_in_store(
                &store,
                &tid,
                status,
                current_timestamp_i64(),
            );
        }
    }

    /// Transitions `task_id` to `status` ONLY when SQLite still holds `Running`,
    /// freeing a stuck slot without overwriting concurrent `Cancelled`/terminal state.
    pub(in crate::handle) fn reconcile_running_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        if let Some((store, tid)) = self.existing_task(task_id) {
            super::work_queue_sync::reconcile_running_status_in_store(
                &store,
                &tid,
                status,
                current_timestamp_i64(),
            );
        }
    }

    /// Reconciles orphaned SQLite `status = 'running'` rows not backed by any
    /// active in-process slot claim, preventing crash-poisoned slots on boot.
    pub(in crate::handle) fn reconcile_orphaned_running_rows(
        &self,
        queued_in_acceptance: &std::collections::BTreeSet<String>,
    ) -> usize {
        let Some(store) = self.existing_store() else {
            return 0;
        };
        let active_ids: std::collections::HashSet<String> = lock(&self.slots)
            .iter()
            .filter_map(|slot| slot.as_ref().map(|entry| entry.task_id.clone()))
            .collect();
        super::work_queue_sync::reconcile_orphaned_running_in_store(
            &store,
            &active_ids,
            queued_in_acceptance,
            current_timestamp_i64(),
        )
    }

    /// Marks every receipt ID in `task_ids` as `Cancelled` in SQLite `work_queue`.
    pub(in crate::handle) fn cancel_tasks<'a>(
        &self,
        task_ids: impl IntoIterator<Item = &'a str>,
    ) {
        let ids: Vec<TaskId> = task_ids
            .into_iter()
            .filter_map(|raw| TaskId::new(raw).ok())
            .collect();
        if ids.is_empty() {
            return;
        }
        let Some(store) = self.existing_store() else {
            return;
        };
        super::work_queue_sync::cancel_tasks_in_store(
            &store,
            &ids,
            current_timestamp_i64(),
        );
    }

    /// Tier 3 (P0) clean context teardown immediately on Work completion
    /// (P1 `270s` same-task warm reuse plugs in here later; disabled in P0).
    pub(in crate::handle) fn teardown_worker_context(
        &self,
        state: &HostState,
        session_id: &str,
        preserve_waiting_approval: bool,
    ) {
        let prefix = format!("{session_id}:");
        lock(&state.tool_args).retain(|key, _| !key.starts_with(&prefix));
        lock(&state.tool_started_at).retain(|key, _| !key.starts_with(&prefix));
        if preserve_waiting_approval {
            state.approvals.clear_on_turn_boundary(
                session_id,
                TurnBoundaryPolicy {
                    clear_denials: true,
                    preserve_pending_approvals: true,
                },
            );
        } else {
            state.approvals.clear_session(session_id);
        }
        self.teardown_count
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

pub(in crate::handle) fn issue_task_business_write(
    task_id: &str,
    workspace_root: PathBuf,
) -> Result<ScopedBusinessWrite, &'static str> {
    let tid = TaskId::new(task_id).map_err(|_| "INVALID_ARGS")?;
    let canonical = canonicalize_capability_root(&workspace_root);
    ScopedBusinessWrite::issue_for_task_scope(
        tid,
        TaskScopeId::generate(),
        canonical,
    )
    .map_err(|_| "project.folder_unavailable")
}

fn canonicalize_capability_root(path: &Path) -> PathBuf {
    let resolved = flowy_core::fs::canonicalize(path)
        .unwrap_or_else(|_| resolve_deepest_ancestor(path));
    let stripped = crate::strip_verbatim_prefix(&resolved);
    if stripped.is_absolute() && !stripped.as_os_str().is_empty() {
        stripped
    } else {
        resolved
    }
}

fn current_timestamp_i64() -> i64 {
    i64::try_from(now_ms()).unwrap_or(i64::MAX)
}
