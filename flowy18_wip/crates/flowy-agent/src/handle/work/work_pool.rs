//! Homogeneous background Work pool coordinator backed by Wave 0 `RuntimeStore`.
//!
//! Enforces the hard 4-slot concurrency cap (`MAX_WORK_SLOTS`), `<15%` available
//! memory pressure throttling, 16-task bounded SQLite `work_queue`, 3-tier
//! lifecycle decoupling (persistent pool -> per-task `ScopedBusinessWrite` ->
//! P0 clean context teardown), and host-only terminal `done` verification gate.

mod intake;
pub(in crate::handle) use self::intake::LEGACY_CARD_RESUME_SCOPE_PREFIX;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_store::{
    BootId, DEFAULT_MAX_QUEUED_WORK, HostExecutionLease, HostImmutableConfig,
    MAX_WORK_SLOTS, RuntimeStore, ScopedBusinessWrite, StoreError, StoreResult,
    TaskId, TaskScopeId, VerificationPolicyTable, WorkQueueStatus, WorkSlotId,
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
    session_id: String,
    root_session_id: Option<String>,
    revoked: Arc<std::sync::atomic::AtomicBool>,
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
    unsettled_workspaces:
        Mutex<Vec<crate::handle::workspace_lock::WorkspaceLease>>,
    slots: Mutex<[Option<ActiveSlotEntry>; WORK_POOL_MAX_SLOTS]>,
    frozen_roots: Mutex<std::collections::HashMap<String, Arc<()>>>,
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
    session_id: String,
    claim: Option<Box<flowy_agent_store::IntakeRecord>>,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
    started: bool,
    revoked: Arc<std::sync::atomic::AtomicBool>,
    business_write: Option<ScopedBusinessWrite>,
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

    pub(in crate::handle) const fn mark_started(&mut self) {
        self.started = true;
    }

    pub(in crate::handle) fn revoke_business_write(&mut self) {
        drop(self.business_write.take());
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
            unsettled_workspaces: Mutex::new(Vec::new()),
            slots: Mutex::new(std::array::from_fn(|_| None)),
            frozen_roots: Mutex::new(std::collections::HashMap::new()),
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
            let opened = if self
                .initialized_store_ever
                .load(std::sync::atomic::Ordering::Acquire)
            {
                Arc::new(RuntimeStore::open_existing_after_init(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?)
            } else {
                RuntimeStore::shared_receipt_store(&self.root, true)?
                    .ok_or(StoreError::RouterTaskConflict)?
            };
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

    #[must_use]
    pub(in crate::handle) fn active_slot_task_ids(
        &self,
    ) -> std::collections::HashSet<String> {
        lock(&self.slots)
            .iter()
            .filter_map(|slot| slot.as_ref().map(|entry| entry.task_id.clone()))
            .collect()
    }

    pub(in crate::handle) fn classify_receipts_for_orphan_reconcile(
        receipts: &[flowy_agent_core::AcceptedMessage],
        waiting_sessions: &std::collections::BTreeSet<String>,
    ) -> (
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
    ) {
        let mut queued_ids = std::collections::BTreeSet::new();
        let mut needs_verification_ids = std::collections::BTreeSet::new();
        for receipt in receipts {
            if receipt.completed_at_ms.is_some() || receipt.cancelled {
                continue;
            }
            if receipt.needs_verification || !receipt.pending_effects.is_empty()
            {
                needs_verification_ids.insert(receipt.id.clone());
                continue;
            }
            let in_waiting_session = receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref())
                .is_some_and(|sid| waiting_sessions.contains(sid));
            if !receipt.dead
                && !receipt.quarantined
                && !receipt.is_assignment()
                && !in_waiting_session
            {
                queued_ids.insert(receipt.id.clone());
            }
        }
        (queued_ids, needs_verification_ids)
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

    #[cfg(test)]
    pub(in crate::handle) fn enqueue_task(
        &self,
        task_id: &str,
        session_id: &str,
        workspace_root: Option<&Path>,
        payload_json: String,
    ) -> StoreResult<()> {
        let worker = flowy_agent_core::SessionRecord {
            id: session_id.to_owned(),
            root_session_id: Some("test-root".to_owned()),
            origin: flowy_agent_core::SessionOrigin::Home,
            ..Default::default()
        };
        let _ = workspace_root;
        self.accept_worker_payload(task_id, &worker, 1, payload_json)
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
        if self.root_frozen(&scope.root_session_id) {
            return Err(StoreError::RouterTaskConflict);
        }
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
                let receipts =
                    flowy_agent_core::AcceptanceQueue::new(self.root.clone())
                        .all()
                        .map_err(|_| "notice.session_storage_failed")?;
                let (queued_ids, needs_verification_ids) =
                    Self::classify_receipts_for_orphan_reconcile(
                        &receipts,
                        &std::collections::BTreeSet::new(),
                    );
                if let Err(err) = self
                    .reconcile_orphaned_running_rows_with_verification(
                        &queued_ids,
                        &needs_verification_ids,
                    )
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
        let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reserved_slot = {
            let mut guard = lock(&self.slots);
            let occupied = guard.iter().filter(|s| s.is_some()).count();
            let chosen = if occupied < effective_limit {
                guard.iter().position(Option::is_none).map(|idx| {
                    guard[idx] = Some(ActiveSlotEntry {
                        task_id: task_id.to_owned(),
                        root_session_id: None,
                        revoked: Arc::clone(&revoked),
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
        Ok(Some(WorkSlotLease {
            pool: Arc::clone(self),
            slot,
            task_id: task_id.to_owned(),
            session_id: session_id.to_owned(),
            claim: None,
            heartbeat: None,
            started: false,
            revoked,
            business_write,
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
                Some(Arc::new(RuntimeStore::open_existing_after_init(
                    &db_path,
                    BootId::generate(),
                    HostImmutableConfig::default(),
                )?))
            } else {
                RuntimeStore::shared_receipt_store(&self.root, false)?
            };
            let Some(opened) = found else {
                return Ok(None);
            };
            self.bind_execution_lease_to_store(&opened)?;
            *guard = Some(Arc::clone(&opened));
            drop(guard);
            self.initialized_store_ever
                .store(true, std::sync::atomic::Ordering::Release);
            opened
        };
        Ok(Some(opened))
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn task_status_for_test(
        &self,
        task_id: &str,
    ) -> Option<WorkQueueStatus> {
        use flowy_agent_store::IntakeStatus;
        let store = self.existing_store().ok()??;
        if let Some(row) = store
            .get_intake(&flowy_agent_store::ReceiptId::new(task_id).ok()?)
            .ok()?
        {
            return Some(match row.status {
                IntakeStatus::Queued | IntakeStatus::Prepared => {
                    WorkQueueStatus::Queued
                }
                IntakeStatus::Claimed | IntakeStatus::Running => {
                    WorkQueueStatus::Running
                }
                IntakeStatus::Completed => WorkQueueStatus::Completed,
                IntakeStatus::Cancelled => WorkQueueStatus::Cancelled,
                _ => WorkQueueStatus::Failed,
            });
        }
        store
            .get_work_item(&TaskId::new(task_id).ok()?)
            .ok()
            .flatten()
            .map(|i| i.status)
    }

    #[cfg(test)]
    pub(in crate::handle) fn reset_cached_store_for_test(&self) {
        *lock(&self.store) = None;
    }

    #[cfg(test)]
    pub(in crate::handle) fn claim_work_for_test(
        self: &Arc<Self>,
        worker: &flowy_agent_core::SessionRecord,
        receipt_id: &str,
        submission_id: &str,
        lease_ms: u64,
    ) -> Result<(WorkSlotLease, String), &'static str> {
        let root_session_id = worker
            .root_session_id
            .clone()
            .ok_or("notice.target_changed_reselect")?;
        let ws = worker.workspace.as_ref().map(|ws| ws.root.as_path());
        let scope_key =
            crate::handle::router::space_state::canonical_context_scope_key(
                &worker.origin,
                ws,
            )
            .ok_or("notice.target_changed_reselect")?;
        let scope = flowy_agent_store::RouterTaskScope {
            root_session_id,
            scope_key,
        };
        let mut lease = self
            .claim_slot_for_task(
                receipt_id,
                &worker.id,
                ws,
                false,
                WORK_POOL_MAX_SLOTS,
            )?
            .ok_or("notice.agent_busy")?;
        let row = lease.claim_work(
            &scope,
            &worker.id,
            submission_id,
            None,
            lease_ms,
        )?;
        let attempt_id = row
            .attempt_id
            .ok_or("notice.session_storage_failed")?
            .as_str()
            .to_owned();
        lease.bind_execution()?;
        lease.mark_started();
        Ok((lease, attempt_id))
    }

    /// Returns `true` iff `task_id` is currently stored as `Queued` in SQLite.
    #[must_use]
    pub(in crate::handle) fn is_task_queued(&self, task_id: &str) -> bool {
        flowy_agent_store::ReceiptId::new(task_id)
            .and_then(|id| self.ensure_store()?.get_intake(&id))
            .is_ok_and(|row| {
                row.is_some_and(|r| {
                    r.status == flowy_agent_store::IntakeStatus::Queued
                })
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
        self.reconcile_non_terminal_task_status(task_id, status);
    }

    /// A callback without an attempt token can only reconcile unclaimed work.
    pub(in crate::handle) fn reconcile_non_terminal_task_status(
        &self,
        task_id: &str,
        status: WorkQueueStatus,
    ) {
        use flowy_agent_store::IntakeStatus;
        let target = match status {
            WorkQueueStatus::Completed => IntakeStatus::Completed,
            WorkQueueStatus::Failed => IntakeStatus::Failed,
            WorkQueueStatus::Cancelled => IntakeStatus::Cancelled,
            WorkQueueStatus::Queued | WorkQueueStatus::Running => return,
        };
        if let Err(err) = self.with_execution_lease(|store, lease| {
            store.reconcile_pending_work(
                lease,
                &flowy_agent_store::ReceiptId::new(task_id)?,
                target,
            )
        }) {
            tracing::error!(target:"flowy.storage",error=%err,"pending Work reconciliation failed");
        }
    }

    pub(in crate::handle) fn reconcile_committed_work_attempt(
        &self,
        receipt_id: &str,
        attempt_id: &str,
        session_id: &str,
        submission_id: &str,
        status: WorkQueueStatus,
    ) -> StoreResult<()> {
        use flowy_agent_store::{
            AttemptId, IntakeStatus, ReceiptId, SessionId,
        };
        let target = match status {
            WorkQueueStatus::Completed => IntakeStatus::Completed,
            WorkQueueStatus::Failed => IntakeStatus::Failed,
            WorkQueueStatus::Cancelled => IntakeStatus::Cancelled,
            WorkQueueStatus::Queued | WorkQueueStatus::Running => {
                return Err(StoreError::RouterTaskConflict);
            }
        };
        let rid = ReceiptId::new(receipt_id)?;
        let att = AttemptId::new(attempt_id)?;
        let sid = SessionId::new(session_id)?;
        self.with_execution_lease(|store, lease| {
            store.reconcile_committed_work_attempt(
                lease,
                &rid,
                &att,
                &sid,
                submission_id,
                target,
            )?;
            Ok(())
        })
    }

    pub(in crate::handle) fn reconcile_committed_assignment_attempt(
        &self,
        receipt_id: &str,
        attempt_id: &str,
        session_id: &str,
        submission_id: &str,
        status: WorkQueueStatus,
    ) -> StoreResult<()> {
        self.reconcile_committed_work_attempt(
            receipt_id,
            attempt_id,
            session_id,
            submission_id,
            status,
        )
    }

    /// Reconciles orphaned SQLite `claimed`/`running` Work rows not backed by
    /// any active in-process slot claim, preventing crash-poisoned slots on boot.
    #[cfg(test)]
    pub(in crate::handle) fn reconcile_orphaned_running_rows(
        &self,
        queued_in_acceptance: &std::collections::BTreeSet<String>,
    ) -> StoreResult<usize> {
        self.reconcile_orphaned_running_rows_with_verification(
            queued_in_acceptance,
            &std::collections::BTreeSet::new(),
        )
    }

    pub(in crate::handle) fn reconcile_orphaned_running_rows_with_verification(
        &self,
        queued_in_acceptance: &std::collections::BTreeSet<String>,
        needs_verification_ids: &std::collections::BTreeSet<String>,
    ) -> StoreResult<usize> {
        self.ensure_authority_for_store_write()?;
        let Some(store) = self.existing_store()? else {
            return Ok(0);
        };
        let now = current_timestamp_i64();
        // Snapshot candidate `claimed`/`running` Work rows from SQLite BEFORE
        // reading `self.slots` so a concurrent in-process claim (which reserves
        // `self.slots` before writing `claimed` to SQLite) can never be
        // misclassified as a predecessor orphan.
        let candidates: Vec<flowy_agent_store::IntakeRecord> = store
            .query_intake_after_restart(now)?
            .active_or_pending
            .into_iter()
            .filter(|row| {
                row.kind == flowy_agent_store::IntakeKind::Work
                    && matches!(
                        row.status,
                        flowy_agent_store::IntakeStatus::Claimed
                            | flowy_agent_store::IntakeStatus::Running
                    )
            })
            .collect();
        if candidates.is_empty() {
            return Ok(0);
        }
        let active_ids = self.active_slot_task_ids();
        let frozen_roots: std::collections::HashSet<String> =
            lock(&self.frozen_roots).keys().cloned().collect();
        let filter = super::work_queue_sync::OrphanReconcileFilter {
            active_task_ids: &active_ids,
            frozen_roots: &frozen_roots,
            queued_in_acceptance,
            needs_verification_ids,
        };
        self.authority.with_lease(|lease| {
            super::work_queue_sync::reconcile_orphaned_running_in_store(
                &store,
                lease,
                &candidates,
                &filter,
                now,
            )
        })
    }

    /// Marks every receipt ID in `task_ids` as `Cancelled` in SQLite `work_queue`.
    pub(in crate::handle) fn cancel_tasks<'a>(
        &self,
        task_ids: impl IntoIterator<Item = &'a str>,
    ) -> StoreResult<()> {
        self.ensure_authority_for_store_write()?;
        let ids = task_ids
            .into_iter()
            .map(flowy_agent_store::ReceiptId::new)
            .collect::<StoreResult<Vec<_>>>()?;
        if !ids.is_empty() {
            self.with_execution_lease(|store, lease| {
                let mut work = Vec::new();
                for id in ids {
                    match store.get_intake(&id)? {
                        Some(row)
                            if row.kind
                                == flowy_agent_store::IntakeKind::Work =>
                        {
                            work.push(id);
                        }
                        Some(_) => {}
                        None if store
                            .receipt_snapshot(id.as_str())?
                            .is_some_and(|r| !r.work) => {}
                        None => return Err(StoreError::RouterTaskNotFound),
                    }
                }
                if work.is_empty() {
                    return Ok(());
                }
                store.cancel_work_intakes(lease, &work)
            })?;
        }
        Ok(())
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
