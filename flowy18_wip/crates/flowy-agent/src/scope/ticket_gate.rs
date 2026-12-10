//! Zero-lock approval wait, deterministic `(vol_id, file_id)` ordered locking,
//! lock-held `prepare()` re-verification, and atomic ticket + WAL `Prepared` commit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flowy_agent_store::{
    ActionReversibility, ApprovalConsumeOutcome, ApprovalTicketRecord,
    ContentDigest, MutationWalEntry, RuntimeStore, TaskId, TicketId,
    VolumeFileId, WalIntentState, WalSeq,
};
use flowy_core::monotonic_clock::MonotonicClock;

use crate::scope::ScopeError;
use crate::scope::handle_guard::TaskScopeGuard;
use crate::scope::member_probe::normalize_strict_rel_path;

type LockKey = (u64, u128);

/// Captured pre-approval member identity and content digest (zero locks held).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberFingerprint {
    pub rel_path: PathBuf,
    pub volume_file_id: VolumeFileId,
    pub sha256: ContentDigest,
    pub byte_len: u64,
}

/// Approval wait payload issued without holding any file or member locks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApprovalBundle {
    pub ticket_id: TicketId,
    pub task_id: TaskId,
    pub action_kind: String,
    pub reversibility: ActionReversibility,
    pub fingerprints: Vec<MemberFingerprint>,
    pub max_member_bytes: u64,
}

#[derive(Debug, Default)]
struct FairLock {
    locked: Mutex<bool>,
    ready: Condvar,
}

impl FairLock {
    fn acquire(self: &Arc<Self>) -> LockPermit {
        let mut guard = self
            .locked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *guard {
            guard = self
                .ready
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *guard = true;
        drop(guard);
        LockPermit(Arc::clone(self))
    }
}

#[derive(Debug)]
struct LockPermit(Arc<FairLock>);

impl Drop for LockPermit {
    fn drop(&mut self) {
        let mut guard = self
            .0
            .locked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = false;
        drop(guard);
        self.0.ready.notify_one();
    }
}

/// Process-local deterministic lock table ordering members strictly by `(volume_id, file_id)`.
#[derive(Clone, Debug, Default)]
pub struct MemberLockTable {
    entries: Arc<Mutex<BTreeMap<LockKey, Arc<FairLock>>>>,
}

impl MemberLockTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires member locks in strict ascending `(volume_id, file_id)` total order.
    pub fn acquire_ordered(
        &self,
        members: &[MemberFingerprint],
    ) -> OrderedMemberLocks {
        let ordered_keys: BTreeSet<LockKey> = members
            .iter()
            .map(|fp| (fp.volume_file_id.volume_id, fp.volume_file_id.file_id))
            .collect();

        let lock_arcs: Vec<(LockKey, Arc<FairLock>)> = {
            let mut table = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ordered_keys
                .into_iter()
                .map(|key| {
                    let lock = Arc::clone(table.entry(key).or_default());
                    (key, lock)
                })
                .collect()
        };

        let mut permits = Vec::with_capacity(lock_arcs.len());
        let mut locked_keys = Vec::with_capacity(lock_arcs.len());
        for (key, lock) in lock_arcs {
            permits.push(lock.acquire());
            locked_keys.push(key);
        }
        OrderedMemberLocks {
            _permits: permits,
            locked_keys,
        }
    }
}

/// RAII guard holding deterministically ordered member locks during `prepare()` + write.
#[derive(Debug)]
pub struct OrderedMemberLocks {
    _permits: Vec<LockPermit>,
    locked_keys: Vec<LockKey>,
}

impl OrderedMemberLocks {
    /// Returns the exact ascending `(volume_id, file_id)` order acquired.
    pub fn locked_keys(&self) -> &[LockKey] {
        &self.locked_keys
    }
}

/// Lease returned after `prepare()` succeeds, ticket is consumed, and WAL `Prepared` lands.
#[derive(Debug)]
pub struct PreparedExecutionLease {
    pub ticket: ApprovalTicketRecord,
    pub wal_seqs: Vec<WalSeq>,
    locks: OrderedMemberLocks,
}

impl PreparedExecutionLease {
    /// Returns the ordered lock keys currently held by this lease.
    pub fn locked_keys(&self) -> &[LockKey] {
        self.locks.locked_keys()
    }
}

/// Parameters describing the approval ticket to issue during zero-lock wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalTicketSpec<'a> {
    pub action_kind: &'a str,
    pub reversibility: ActionReversibility,
    pub ttl: Duration,
    pub max_member_bytes: u64,
}

/// Phase 1: Captures fingerprints with **zero locks held** and persists a monotonic TTL ticket.
pub fn issue_approval_wait_ticket(
    guard: &TaskScopeGuard,
    target_rel_paths: &[PathBuf],
    spec: ApprovalTicketSpec<'_>,
    store: &RuntimeStore,
    clock: &dyn MonotonicClock,
) -> Result<PendingApprovalBundle, ScopeError> {
    let mut deduped = BTreeSet::new();
    let mut fingerprints = Vec::with_capacity(target_rel_paths.len());
    for rel in target_rel_paths {
        let norm = normalize_strict_rel_path(rel)?;
        if deduped.insert(normalized_key_str(&norm)) {
            let live =
                guard.inspect_member_live(&norm, spec.max_member_bytes)?;
            fingerprints.push(MemberFingerprint {
                rel_path: live.rel_path,
                volume_file_id: live.volume_file_id,
                sha256: live.sha256,
                byte_len: live.byte_len,
            });
        }
    }
    fingerprints.sort_by(|a, b| {
        (
            a.volume_file_id.volume_id,
            a.volume_file_id.file_id,
            normalized_key_str(&a.rel_path),
        )
            .cmp(&(
                b.volume_file_id.volume_id,
                b.volume_file_id.file_id,
                normalized_key_str(&b.rel_path),
            ))
    });

    let ticket_id = TicketId::generate();
    let task_id = guard.task_id().clone();
    store.with_short_write_tx(|tx| {
        tx.issue_approval_ticket(
            ticket_id.clone(),
            task_id.clone(),
            spec.action_kind,
            spec.reversibility,
            clock,
            spec.ttl,
        )?;
        Ok(())
    })?;

    Ok(PendingApprovalBundle {
        ticket_id,
        task_id,
        action_kind: spec.action_kind.to_owned(),
        reversibility: spec.reversibility,
        fingerprints,
        max_member_bytes: spec.max_member_bytes,
    })
}

/// Phase 2: Acquires ordered member locks and re-verifies every member in `prepare()`.
///
/// Burns the ticket on any drift, and atomically consumes the ticket plus writes
/// WAL `Prepared` intents in one `SQLite` transaction on success.
pub fn confirm_and_prepare(
    guard: &TaskScopeGuard,
    locks: &MemberLockTable,
    bundle: &PendingApprovalBundle,
    store: &RuntimeStore,
    clock: &dyn MonotonicClock,
) -> Result<PreparedExecutionLease, ScopeError> {
    if guard.task_id() != &bundle.task_id {
        return Err(ScopeError::TicketInvalidated {
            ticket_id: bundle.ticket_id.as_str().to_owned(),
            reason: "guard task_id does not match approval ticket task_id"
                .to_owned(),
        });
    }
    let ordered_locks = locks.acquire_ordered(&bundle.fingerprints);

    // Lock-held `prepare()` re-verification.
    for expected in &bundle.fingerprints {
        let live = match guard
            .inspect_member_live(&expected.rel_path, bundle.max_member_bytes)
        {
            Ok(info) => info,
            Err(err) => {
                burn_stale_ticket(store, &bundle.ticket_id, clock);
                return Err(err);
            }
        };
        if live.volume_file_id != expected.volume_file_id
            || live.sha256 != expected.sha256
            || live.byte_len != expected.byte_len
        {
            burn_stale_ticket(store, &bundle.ticket_id, clock);
            return Err(ScopeError::MemberChanged {
                path: expected.rel_path.clone(),
                reason: format!(
                    "expected id {:?} digest {} ({} bytes), observed id {:?} digest {} ({} bytes)",
                    expected.volume_file_id,
                    expected.sha256,
                    expected.byte_len,
                    live.volume_file_id,
                    live.sha256,
                    live.byte_len
                ),
            });
        }
    }

    // Single atomic transaction: consume ticket + compute latest wal_seq + append WAL `Prepared` intents.
    let now_ms = current_epoch_ms();

    let tx_outcome = store.with_short_write_tx(|tx| {
        let ticket = match tx
            .try_consume_approval_ticket(&bundle.ticket_id, clock)?
        {
            ApprovalConsumeOutcome::Consumed(record) => record,
            ApprovalConsumeOutcome::Expired => {
                return Ok(Err(ScopeError::TicketInvalidated {
                    ticket_id: bundle.ticket_id.as_str().to_owned(),
                    reason: "monotonic TTL expired".to_owned(),
                }));
            }
            ApprovalConsumeOutcome::InvalidatedByRestart => {
                return Ok(Err(ScopeError::TicketInvalidated {
                    ticket_id: bundle.ticket_id.as_str().to_owned(),
                    reason: "invalidated across process restart".to_owned(),
                }));
            }
            ApprovalConsumeOutcome::AlreadyConsumed => {
                return Ok(Err(ScopeError::TicketInvalidated {
                    ticket_id: bundle.ticket_id.as_str().to_owned(),
                    reason: "ticket already consumed or invalidated".to_owned(),
                }));
            }
            ApprovalConsumeOutcome::NotFound => {
                return Ok(Err(ScopeError::TicketInvalidated {
                    ticket_id: bundle.ticket_id.as_str().to_owned(),
                    reason: "ticket not found".to_owned(),
                }));
            }
        };

        let mut next_seq = tx.latest_wal_seq(&bundle.task_id)?;
        let mut wal_seqs = Vec::with_capacity(bundle.fingerprints.len());
        for fp in &bundle.fingerprints {
            next_seq = next_seq.next_for_task(&bundle.task_id)?;
            let target_abs = guard.root().join(&fp.rel_path);
            let entry = MutationWalEntry {
                task_id: bundle.task_id.clone(),
                wal_seq: next_seq,
                target_path: target_abs.to_string_lossy().into_owned(),
                before_sha256: Some(fp.sha256),
                after_sha256: None,
                intent_state: WalIntentState::Prepared,
                volume_file_id: Some(fp.volume_file_id),
                recorded_at_ms: now_ms,
            };
            tx.append_mutation_wal(&entry)?;
            wal_seqs.push(next_seq);
        }
        Ok(Ok((ticket, wal_seqs)))
    })?;

    let (ticket, wal_seqs) = tx_outcome?;
    Ok(PreparedExecutionLease {
        ticket,
        wal_seqs,
        locks: ordered_locks,
    })
}

fn burn_stale_ticket(
    store: &RuntimeStore,
    ticket_id: &TicketId,
    clock: &dyn MonotonicClock,
) {
    let _ = store.consume_approval_ticket(ticket_id, clock);
}

fn normalized_key_str(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        raw.to_ascii_lowercase()
    } else {
        raw
    }
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
