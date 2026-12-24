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
    HostExecutionLease, HostImmutableConfig, MAX_WORK_SLOTS, RuntimeStore,
    ScopedBusinessWrite, StoreError, StoreResult, TaskId, TaskScopeId,
    VerificationPolicyTable, WorkQueueStatus, WorkSlotId,
};

use super::execution_authority::ExecutionAuthorityGate;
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
/// Lock ordering: `store -> authority.lease`; `slots` and `memory_probe` are
/// leaf locks never nested with each other or with outer host locks.
pub(in crate::handle) struct WorkPoolCoordinator {
    root: PathBuf,
    store: Mutex<Option<Arc<RuntimeStore>>>,
    authority: ExecutionAuthorityGate,
    initialized_store_ever: std::sync::atomic::AtomicBool,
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
    fn from_store(
        root: PathBuf,
        store: Option<Arc<RuntimeStore>>,
        lease: Option<HostExecutionLease>,
    ) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        let default_probe: Arc<dyn MemoryPressureProbe> =
            Arc::new(StaticHealthyMemoryProbe);
        #[cfg(not(any(test, feature = "test-support")))]
        let default_probe: Arc<dyn MemoryPressureProbe> =
            Arc::new(HostMemoryPressureProbe);
        let initialized = store.is_some();
        Self {
            root,
            store: Mutex::new(store),
            authority: ExecutionAuthorityGate::new(lease),
            initialized_store_ever: std::sync::atomic::AtomicBool::new(
                initialized,
            ),
            slots: Mutex::new(std::array::from_fn(|_| None)),
            memory_probe: Mutex::new(default_probe),
            last_enqueue_ts_ms: std::sync::atomic::AtomicI64::new(0),
            teardown_count: std::sync::atomic::AtomicU64::new(0),
            boot_recovery_deferred: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(in crate::handle) fn acquire_execution_authority(
        &self,
    ) -> StoreResult<()> {
        let store = lock(&self.store).clone();
        self.authority
            .acquire_for_root(&self.root, store.as_deref())
    }

    #[must_use]
    pub(in crate::handle) fn has_execution_authority(&self) -> bool {
        self.authority.has_authority()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn observed_unclean_prev_host(&self) -> bool {
        self.authority.observed_unclean_prev_host()
    }

    pub(in crate::handle) fn ensure_execution_authority(
        &self,
    ) -> Result<(), &'static str> {
        let store = lock(&self.store).clone();
        self.authority
            .ensure_authority(&self.root, store.as_deref())
    }

    pub(in crate::handle) fn mark_execution_clean_exit(
        &self,
    ) -> StoreResult<()> {
        let store = lock(&self.store).clone();
        self.authority.mark_clean_exit(store.as_deref())
    }

    pub(in crate::handle) fn revoke_execution_authority_without_unlocking(
        &self,
    ) {
        self.authority.revoke_without_releasing_lock();
    }

    pub(in crate::handle) fn release_execution_authority_on_drop(&self) {
        self.authority.release_on_drop();
    }

    fn bind_execution_lease_to_store(
        &self,
        store: &RuntimeStore,
    ) -> StoreResult<()> {
        self.authority.bind_to_store(store)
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
        Self::from_store(root, None, None)
    }

    #[cfg(test)]
    pub(in crate::handle) fn new_in_memory(root: PathBuf) -> StoreResult<Self> {
        let store = Arc::new(RuntimeStore::open_in_memory(
            BootId::generate(),
            HostImmutableConfig::default(),
        )?);
        let (lease, _) = store.acquire_execution_authority()?;
        Ok(Self::from_store(root, Some(store), Some(lease)))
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

    /// Lazily opens or returns the persistent `RuntimeStore` (`runtime.sqlite`).
    ///
    /// Serialized behind `self.store` so only one thread can ever invoke
    /// `RuntimeStore::open` with a fresh `BootId` per coordinator instance.
    /// Fails closed if the database disappeared after earlier initialization.
    pub(in crate::handle) fn ensure_store(
        &self,
    ) -> StoreResult<Arc<RuntimeStore>> {
        let opened = {
            let mut guard = lock(&self.store);
            if let Some(existing) = guard.as_ref() {
                return Ok(Arc::clone(existing));
            }
            if self.authority.is_denied() {
                return Err(StoreError::ExecutionAuthorityRequired {
                    reason: "execution host authority denied".to_owned(),
                });
            }
            let db_path = self.root.join("runtime.sqlite");
            let store = if self
                .initialized_store_ever
                .load(std::sync::atomic::Ordering::Acquire)
            {
                RuntimeStore::open_existing_after_init(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?
            } else {
                RuntimeStore::open(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?
            };
            let opened = Arc::new(store);
            self.bind_execution_lease_to_store(&opened)?;
            *guard = Some(Arc::clone(&opened));
            drop(guard);
            self.initialized_store_ever
                .store(true, std::sync::atomic::Ordering::Release);
            opened
        };
        Ok(opened)
    }

    /// Returns the single shared `Arc<RuntimeStore>` across `AgentHandle`,
    /// lazily opening `<root>/runtime.sqlite` once with a single `BootId`.
    pub(in crate::handle) fn runtime_store(
        &self,
    ) -> Result<Arc<RuntimeStore>, &'static str> {
        self.ensure_store().map_err(|err| {
            tracing::error!(
                target: "flowy.storage",
                root = %self.root.display(),
                error = %err,
                "failed to open runtime store"
            );
            "notice.session_storage_failed"
        })
    }

    /// Returns the shared `Arc<RuntimeStore>` if already initialized or present
    /// on disk without eagerly creating a brand-new database file.
    ///
    /// Propagates corruption, permission denial, unexpected post-init absence,
    /// orphan sidecars, schema mismatch, and indeterminate existence as `Err(...)`.
    pub(in crate::handle) fn existing_runtime_store(
        &self,
    ) -> StoreResult<Option<Arc<RuntimeStore>>> {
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
        self.ensure_authority_for_store_write()?;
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
        self.ensure_authority_for_store_write()?;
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

    fn ensure_authority_for_store_write(&self) -> StoreResult<()> {
        self.ensure_execution_authority().map_err(|_| {
            StoreError::ExecutionAuthorityRequired {
                reason: "execution host authority required for store mutation"
                    .to_owned(),
            }
        })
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
        self.ensure_execution_authority()?;
        // If boot-time recovery deferred on transient `<db>-writer.lock`
        // contention, try a synchronous non-blocking exclusive reconcile before
        // claiming a slot so an orphaned SQLite `running` row cannot poison slot 0.
        if self.is_boot_recovery_deferred() {
            let store_opt = self.existing_store().map_err(|err| {
                tracing::error!(
                    target: "flowy.storage",
                    error = %err,
                    "cannot open runtime store during deferred boot reconcile"
                );
                "notice.session_storage_failed"
            })?;
            if let Some(store) = store_opt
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
                if let Err(err) =
                    self.reconcile_orphaned_running_rows(&queued_ids)
                {
                    tracing::error!(
                        target: "flowy.storage",
                        error = %err,
                        "failed deferred boot orphan reconcile before slot claim"
                    );
                    drop(guard);
                    return Err("notice.session_storage_failed");
                }
                drop(guard);
            }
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
        let in_store = if task_id.starts_with("assignment-accepted-") {
            false
        } else {
            match self.try_mark_sqlite_running(task_id, slot) {
                Ok(marked) => marked,
                Err(err) => {
                    drop(business_write);
                    self.release_slot_entry(slot, task_id);
                    return Err(err);
                }
            }
        };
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

    fn existing_store(&self) -> StoreResult<Option<Arc<RuntimeStore>>> {
        let opened = {
            let mut guard = lock(&self.store);
            if let Some(existing) = guard.as_ref() {
                return Ok(Some(Arc::clone(existing)));
            }
            let db_path = self.root.join("runtime.sqlite");
            let found = if self
                .initialized_store_ever
                .load(std::sync::atomic::Ordering::Acquire)
            {
                Some(RuntimeStore::open_existing_after_init(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?)
            } else {
                RuntimeStore::open_existing(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?
            };
            let Some(store) = found else {
                return Ok(None);
            };
            let opened = Arc::new(store);
            self.bind_execution_lease_to_store(&opened)?;
            *guard = Some(Arc::clone(&opened));
            drop(guard);
            self.initialized_store_ever
                .store(true, std::sync::atomic::Ordering::Release);
            opened
        };
        Ok(Some(opened))
    }

    fn existing_task(
        &self,
        task_id: &str,
    ) -> StoreResult<Option<(Arc<RuntimeStore>, TaskId)>> {
        let Some(store) = self.existing_store()? else {
            return Ok(None);
        };
        let Ok(tid) = TaskId::new(task_id) else {
            return Ok(None);
        };
        Ok(Some((store, tid)))
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn task_status_for_test(
        &self,
        task_id: &str,
    ) -> Option<WorkQueueStatus> {
        let (store, tid) = self.existing_task(task_id).ok().flatten()?;
        store.get_work_item(&tid).ok().flatten().map(|i| i.status)
    }

    #[cfg(test)]
    pub(in crate::handle) fn reset_cached_store_for_test(&self) {
        *lock(&self.store) = None;
    }

    /// Returns `true` iff `task_id` is currently stored as `Queued` in SQLite.
    #[must_use]
    pub(in crate::handle) fn is_task_queued(&self, task_id: &str) -> bool {
        match self.existing_task(task_id) {
            Ok(Some((store, tid))) => {
                super::work_queue_sync::is_task_queued_in_store(&store, &tid)
            }
            Ok(None) => false,
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    task_id,
                    error = %err,
                    "failed to query runtime store for queued status"
                );
                false
            }
        }
    }

    fn try_mark_sqlite_running(
        &self,
        task_id: &str,
        slot: WorkSlotId,
    ) -> Result<bool, &'static str> {
        let Some((store, tid)) =
            self.existing_task(task_id).map_err(|err| {
                tracing::error!(
                    target: "flowy.storage",
                    task_id,
                    error = %err,
                    "failed to open runtime store while claiming slot"
                );
                "notice.session_storage_failed"
            })?
        else {
            return Ok(false);
        };
        super::work_queue_sync::claim_target_work_in_tx(
            &store,
            &tid,
            slot,
            current_timestamp_i64(),
        )
        .map_err(|err| {
            tracing::error!(
                target: "flowy.storage",
                task_id,
                error = %err,
                "failed to claim target work item in sqlite"
            );
            "notice.session_storage_failed"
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
        if let Err(err) = self.ensure_authority_for_store_write() {
            tracing::warn!(
                target: "flowy.storage",
                task_id,
                error = %err,
                "skipping work_queue settlement without execution authority"
            );
            return;
        }
        match self.existing_task(task_id) {
            Ok(Some((store, tid))) => {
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
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    task_id,
                    error = %err,
                    "failed to open runtime store while settling task status"
                );
            }
        }
    }

    pub(in crate::handle) fn reconcile_non_terminal_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        if let Err(err) = self.ensure_authority_for_store_write() {
            tracing::warn!(
                target: "flowy.storage",
                task_id,
                error = %err,
                "skipping non-terminal work_queue reconcile without execution authority"
            );
            return;
        }
        match self.existing_task(task_id) {
            Ok(Some((store, tid))) => {
                super::work_queue_sync::reconcile_non_terminal_status_in_store(
                    &store,
                    &tid,
                    status,
                    current_timestamp_i64(),
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    task_id,
                    error = %err,
                    "failed to open runtime store while reconciling non-terminal task"
                );
            }
        }
    }

    /// Transitions `task_id` to `status` ONLY when SQLite still holds `Running`,
    /// freeing a stuck slot without overwriting concurrent `Cancelled`/terminal state.
    pub(in crate::handle) fn reconcile_running_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        if let Err(err) = self.ensure_authority_for_store_write() {
            tracing::warn!(
                target: "flowy.storage",
                task_id,
                error = %err,
                "skipping running work_queue reconcile without execution authority"
            );
            return;
        }
        match self.existing_task(task_id) {
            Ok(Some((store, tid))) => {
                super::work_queue_sync::reconcile_running_status_in_store(
                    &store,
                    &tid,
                    status,
                    current_timestamp_i64(),
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    task_id,
                    error = %err,
                    "failed to open runtime store while reconciling running task"
                );
            }
        }
    }

    /// Reconciles orphaned SQLite `status = 'running'` rows not backed by any
    /// active in-process slot claim, preventing crash-poisoned slots on boot.
    pub(in crate::handle) fn reconcile_orphaned_running_rows(
        &self,
        queued_in_acceptance: &std::collections::BTreeSet<String>,
    ) -> StoreResult<usize> {
        self.ensure_authority_for_store_write()?;
        let Some(store) = self.existing_store()? else {
            return Ok(0);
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
    ) -> StoreResult<()> {
        self.ensure_authority_for_store_write()?;
        let ids: Vec<TaskId> = task_ids
            .into_iter()
            .filter_map(|raw| TaskId::new(raw).ok())
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let Some(store) = self.existing_store()? else {
            return Ok(());
        };
        super::work_queue_sync::cancel_tasks_in_store(
            &store,
            &ids,
            current_timestamp_i64(),
        )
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
