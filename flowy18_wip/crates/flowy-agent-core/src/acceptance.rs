//! Durable receipt metadata. Work execution belongs to the SQL intake claim.
use flowy_agent_store::sqlite_runtime::{
    ReceiptChange, ReceiptSnapshot, RuntimeStore,
};
use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};
mod assignment;
use serde::{Deserialize, Serialize};

use crate::retry_policy::{EffectOutcome, FailureClass, PendingExternalEffect};
use crate::session::{
    RequiredDeliverable, SessionOrigin, SessionRole, SessionWorkspace,
    WorkDependencySpec,
};
use crate::types::PromptSubmission;

/// Captured conversation origin, workspace, and role intent for a cold-start
/// empty-draft receipt accepted before any live session exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftTarget {
    pub origin: SessionOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SessionWorkspace>,
    pub role: SessionRole,
}

/// Lineage metadata captured atomically with an acceptance receipt.
///
/// Recovery uses this to restore original question and dispatch identity even if
/// secondary session ledgers were interrupted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchOrigin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_task_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<WorkDependencySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_deliverables: Vec<RequiredDeliverable>,
    /// Raw declared workspace-relative target file paths from `dispatch_work.expected_files`,
    /// used for fail-closed fine-grained workspace locking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_write_paths: Vec<String>,
}

struct AcceptReceiptRequest<'a> {
    session_hint: Option<&'a str>,
    text: &'a str,
    strict_target: bool,
    dispatch_request_id: Option<&'a str>,
    target: Option<DraftTarget>,
    origin: DispatchOrigin,
    submission: Option<PromptSubmission>,
    now_ms: u64,
}

/// One message the host has taken responsibility for but has not run yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedMessage {
    /// Stable receipt id handed back to the caller. Never reused.
    pub id: String,
    /// Present only on a host-authorized assignment receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_id: Option<String>,
    /// The host durably accounted for this terminal assignment. Only
    /// the dedicated acknowledgement field can restore this flag.
    #[serde(skip)]
    pub assignment_acknowledged: bool,
    /// The session the user was looking at when they submitted this.
    ///
    /// Deliberately **optional and non-binding**: at accept time we do not know
    /// which work this belongs to, and pinning it to a freshly created empty
    /// session would attach the receipt to a conversation the user never had.
    /// Deciding ownership is the router's job, later.
    #[serde(default)]
    pub session_hint: Option<String>,
    pub text: String,
    pub created_at_ms: u64,
    /// Set once a turn has picked this message up. Kept so a restart can still
    /// explain what happened to an early submission.
    #[serde(default)]
    pub taken_at_ms: Option<u64>,
    /// The current claim. `None` means claimable; an expired lease is
    /// claimable again (at-least-once), an unexpired one is not.
    #[serde(default)]
    pub lease: Option<Box<Lease>>,
    /// Set once the claimed attempt finished; a completed receipt never
    /// returns to `pending`.
    #[serde(default)]
    pub completed_at_ms: Option<u64>,
    /// Earliest time this receipt may be claimed again after a release.
    #[serde(default)]
    pub available_at_ms: Option<u64>,
    /// How many times the receipt has been claimed.
    #[serde(default)]
    pub attempts: u32,
    /// Terminal: the host gave up after exhausting its retry budget. The
    /// record stays for inspection; it is never claimed again.
    #[serde(default)]
    pub dead: bool,
    /// Terminal: cancelled explicitly by user/host intent; never claimed again.
    #[serde(default)]
    pub cancelled: bool,
    /// Quarantined because interior store corruption occurred after this
    /// receipt was already taken, so its terminal outcome is uncertain and it
    /// must not be silently re-dispatched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quarantined: bool,
    /// Last attempt id that claimed this receipt, kept even after lease expiry
    /// so crash recovery can reconcile against committed engine history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_id: Option<String>,
    /// Target session bound before invoking the engine on the latest attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    /// Submission id bound before invoking the engine on the latest attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// When `true`, `target_session_id` / `session_hint` is a strict Worker
    /// binding: if the target session was deleted or invalidated, the host
    /// MUST cancel this receipt instead of spawning a new Home session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict_target: bool,
    /// Optional Router dispatch request identifier for audit and reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_request_id: Option<String>,
    /// Root Router conversation id that dispatched or owns this receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_session_id: Option<String>,
    /// Originating user prompt `submission-...` id that triggered this work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    /// Canonical dispatch/resume identity (`req:...`, `call:...`, `resume:...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_identity: Option<String>,
    /// Canonical SHA-256 fingerprint of the dispatch payload for idempotency checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_fingerprint: Option<String>,
    /// Captured cold-start origin, workspace, and role intent when accepted from
    /// an empty Home/Project draft (boxed to keep `AcceptedMessage` compact).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_target: Option<Box<DraftTarget>>,
    /// Classified failure category recorded on dead/failed settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<FailureClass>,
    /// True when an external mutating effect timed out/failed with unknown result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_verification: bool,
    /// Latest failure diagnostic recorded for this receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Non-readonly actions tracked for the latest execution attempt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_effects: Vec<PendingExternalEffect>,
    /// Target task version pinned to this receipt (`None` for legacy/unversioned receipts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_task_version: Option<u32>,
    /// Single-predecessor dependency attached to this dispatch receipt, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<WorkDependencySpec>,
    /// Required file deliverables pinned on the current dispatch contract.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_deliverables: Vec<RequiredDeliverable>,
    /// Raw declared workspace-relative target file paths from `dispatch_work.expected_files`,
    /// used for fail-closed fine-grained workspace locking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_write_paths: Vec<String>,
    /// Optional structured submission payload (skills, context references,
    /// authorized attachments, and display text) persisted across replay,
    /// retries, and reopening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission: Option<PromptSubmission>,
}

/// Reason metadata persisted atomically alongside terminal dead settlement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryBlockNote {
    pub failure_class: FailureClass,
    pub needs_verification: bool,
    pub error: String,
}

/// Externally observable lifecycle state for one receipt at a point in time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptState {
    Queued,
    Running,
    Retrying,
    Completed,
    Cancelled,
    Quarantined,
    Dead,
}

/// A claim on one receipt. The attempt id lets only the owner complete or
/// release it; the expiry lets a crashed attempt be retried.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub attempt_id: String,
    pub expires_at_ms: u64,
}

impl AcceptReceiptRequest<'_> {
    fn into_message(
        self,
        id: String,
        assignment_id: Option<String>,
    ) -> AcceptedMessage {
        let AcceptReceiptRequest {
            session_hint,
            text,
            strict_target,
            dispatch_request_id,
            target,
            origin,
            submission,
            now_ms,
        } = self;
        let hint = session_hint.map(str::to_owned);
        let request_id = dispatch_request_id.map(str::to_owned);
        let draft_target = target.map(Box::new);
        AcceptedMessage {
            id,
            assignment_id,
            assignment_acknowledged: false,
            session_hint: hint.clone(),
            text: text.to_owned(),
            created_at_ms: now_ms,
            taken_at_ms: None,
            lease: None,
            completed_at_ms: None,
            available_at_ms: None,
            attempts: 0,
            dead: false,
            cancelled: false,
            quarantined: false,
            last_attempt_id: None,
            target_session_id: if strict_target { hint } else { None },
            submission_id: None,
            strict_target,
            dispatch_request_id: request_id,
            router_session_id: origin.router_session_id,
            origin_message_id: origin.origin_message_id,
            dispatch_identity: origin.dispatch_identity,
            dispatch_fingerprint: origin.dispatch_fingerprint,
            draft_target,
            failure_class: None,
            needs_verification: false,
            last_error: None,
            pending_effects: Vec::new(),
            expected_task_version: origin.expected_task_version,
            dependency: origin.dependency,
            expected_deliverables: origin.expected_deliverables,
            expected_write_paths: origin.expected_write_paths,
            submission,
        }
    }
}

impl AcceptedMessage {
    /// Whether this receipt is currently claimable at `now_ms`.
    #[must_use]
    pub fn is_claimable(&self, now_ms: u64) -> bool {
        !self.dead
            && !self.cancelled
            && !self.quarantined
            && !self.needs_verification
            && self.completed_at_ms.is_none()
            && self
                .available_at_ms
                .is_none_or(|available| available <= now_ms)
            && self
                .lease
                .as_ref()
                .is_none_or(|lease| lease.expires_at_ms <= now_ms)
    }

    #[must_use]
    pub fn state_at(&self, now_ms: u64) -> ReceiptState {
        if self.completed_at_ms.is_some() {
            ReceiptState::Completed
        } else if self.cancelled {
            ReceiptState::Cancelled
        } else if self.dead {
            ReceiptState::Dead
        } else if self.quarantined {
            ReceiptState::Quarantined
        } else if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.expires_at_ms > now_ms)
        {
            ReceiptState::Running
        } else if self.attempts > 0 {
            ReceiptState::Retrying
        } else {
            ReceiptState::Queued
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredReceipt {
    receipt: AcceptedMessage,
    acknowledged: bool,
}

fn timestamp(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

impl AcceptedMessage {
    fn body(&self) -> io::Result<String> {
        serde_json::to_string(&StoredReceipt {
            receipt: self.clone(),
            acknowledged: self.assignment_acknowledged,
        })
        .map_err(io::Error::other)
    }
    // Strict routing also applies to deferred user messages. Only a Worker
    // dispatched by a Router or a recorded assignment uses Work admission.
    fn is_work_receipt(&self) -> bool {
        self.is_assignment()
            || (self.strict_target && self.router_session_id.is_some())
    }
    const fn snapshot_status(&self) -> &'static str {
        if self.cancelled {
            "cancelled"
        } else if self.completed_at_ms.is_some() {
            "completed"
        } else if self.needs_verification || self.quarantined {
            "needs_verification"
        } else if self.dead {
            "dead"
        } else if self.lease.is_some() {
            "claimed"
        } else {
            "queued"
        }
    }

    fn snapshot(&self) -> io::Result<ReceiptSnapshot> {
        Ok(ReceiptSnapshot {
            id: self.id.clone(),
            assignment_id: self.assignment_id.clone(),
            dispatch_identity: self.dispatch_identity.clone(),
            dispatch_request_id: self.dispatch_request_id.clone(),
            root_session_id: self
                .router_session_id
                .clone()
                .or_else(|| self.session_hint.clone()),
            work: self.is_work_receipt(),
            status: self.snapshot_status().into(),
            attempt_id: self.last_attempt_id.clone(),
            lease_until_ms: self
                .lease
                .as_ref()
                .map(|lease| timestamp(lease.expires_at_ms)),
            available_at_ms: timestamp(
                self.available_at_ms.unwrap_or(self.created_at_ms),
            ),
            created_at_ms: timestamp(self.created_at_ms),
            body: self.body()?,
        })
    }

    fn decode(snapshot: ReceiptSnapshot) -> io::Result<Self> {
        let StoredReceipt {
            mut receipt,
            acknowledged,
        } = serde_json::from_str(&snapshot.body)?;
        receipt.assignment_acknowledged = acknowledged;
        if receipt.id != snapshot.id
            || receipt.assignment_id != snapshot.assignment_id
            || receipt.is_work_receipt() != snapshot.work
            || receipt
                .router_session_id
                .as_ref()
                .or(receipt.session_hint.as_ref())
                != snapshot.root_session_id.as_ref()
            || receipt.snapshot_status() != snapshot.status
            || receipt.last_attempt_id != snapshot.attempt_id
            || receipt
                .lease
                .as_ref()
                .map(|lease| timestamp(lease.expires_at_ms))
                != snapshot.lease_until_ms
            || receipt.lease.as_ref().is_some_and(|lease| {
                Some(&lease.attempt_id) != receipt.last_attempt_id.as_ref()
            })
            || receipt.dispatch_identity != snapshot.dispatch_identity
            || receipt.dispatch_request_id != snapshot.dispatch_request_id
            || (!receipt.is_assignment() && acknowledged)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "receipt identity mismatch",
            ));
        }
        if receipt.is_assignment() {
            receipt.assignment_acceptance()?;
            if receipt.pending_effects.iter().any(|effect| {
                Some(effect.attempt_id.as_str())
                    != receipt.last_attempt_id.as_deref()
            }) || (acknowledged
                && !receipt.cancelled
                && receipt.completed_at_ms.is_none())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid assignment metadata",
                ));
            }
        }
        Ok(receipt)
    }
    fn release_attempt(
        &mut self,
        now_ms: u64,
        retry_after_ms: u64,
        unstarted: bool,
    ) {
        self.lease = None;
        if unstarted {
            self.attempts = self.attempts.saturating_sub(1);
            self.submission_id = None;
            if self.attempts == 0 {
                self.taken_at_ms = None;
                self.last_attempt_id = None;
                self.available_at_ms = (retry_after_ms > 0)
                    .then(|| now_ms.saturating_add(retry_after_ms));
                return;
            }
        }
        self.available_at_ms = Some(now_ms.saturating_add(retry_after_ms));
    }
}

type PendingAndVisibleReceipts =
    (Vec<AcceptedMessage>, Vec<(AcceptedMessage, ReceiptState)>);

#[derive(Clone, Debug)]
pub struct AcceptanceQueue {
    root: PathBuf,
}

impl AcceptanceQueue {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    fn store(&self, create: bool) -> io::Result<Option<Arc<RuntimeStore>>> {
        RuntimeStore::shared_receipt_store(&self.root, create)
            .map_err(io::Error::other)
    }
    fn commit(&self, changes: &[ReceiptChange]) -> io::Result<()> {
        self.store(true)?
            .ok_or_else(|| io::Error::other("receipt store unavailable"))?
            .apply_receipt_changes(changes)
            .map_err(io::Error::other)
    }
    fn save(
        &self,
        before: Option<String>,
        receipt: &AcceptedMessage,
    ) -> io::Result<()> {
        self.commit(&[ReceiptChange {
            before,
            after: receipt.snapshot()?,
        }])
    }
    fn get_in_store(
        store: &RuntimeStore,
        id: &str,
    ) -> io::Result<Option<AcceptedMessage>> {
        store
            .receipt_snapshot(id)
            .map_err(io::Error::other)?
            .map(AcceptedMessage::decode)
            .transpose()
    }
    fn save_in_store(
        store: &RuntimeStore,
        before: Option<String>,
        receipt: &AcceptedMessage,
    ) -> io::Result<()> {
        store
            .apply_receipt_changes(&[ReceiptChange {
                before,
                after: receipt.snapshot()?,
            }])
            .map_err(io::Error::other)
    }
    // Serialize local read/modify/write operations. SQL also compares the exact
    // previous body in the write transaction for other handles or processes.
    fn queue_lock(&self) -> Arc<Mutex<()>> {
        type Locks = HashMap<PathBuf, std::sync::Weak<Mutex<()>>>;
        static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
        let mut locks = LOCKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, item| item.strong_count() > 0);
        if let Some(lock) =
            locks.get(&self.root).and_then(std::sync::Weak::upgrade)
        {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(self.root.clone(), Arc::downgrade(&lock));
        lock
    }
    pub fn reconciliation_receipts(&self) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .reconciliation_receipt_snapshots()
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }
    pub fn active(&self) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .active_receipt_snapshots()
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }

    pub fn non_cancelled_work_receipts(
        &self,
        router_session_id: Option<&str>,
    ) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .non_cancelled_work_receipt_snapshots(router_session_id)
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }

    pub fn receipts_for_roots(
        &self,
        root_session_ids: &[&str],
        receipt_ids: &[&str],
    ) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .receipt_snapshots_for_roots(root_session_ids, receipt_ids)
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }

    pub fn child_work_receipts(
        &self,
        root_session_ids: &[&str],
        receipt_ids: &[&str],
    ) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .child_work_receipt_snapshots(root_session_ids, receipt_ids)
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }

    /// Rewrite offline workspace paths before the migrated store becomes live.
    /// No SQL transaction is held while the host resolves filesystem paths.
    pub fn relocate_receipts(
        &self,
        mut rewrite: impl FnMut(&mut serde_json::Value),
    ) -> io::Result<()> {
        let Some(store) = self.store(false)? else {
            return Ok(());
        };
        let mut changes = Vec::new();
        for row in store.receipt_snapshots().map_err(io::Error::other)? {
            let before = row.body.clone();
            let mut receipt = AcceptedMessage::decode(row)?;
            let mut value = serde_json::to_value(&receipt)?;
            rewrite(&mut value);
            let mut rewritten: AcceptedMessage = serde_json::from_value(value)?;
            rewritten.assignment_acknowledged = receipt.assignment_acknowledged;
            receipt.draft_target.clone_from(&rewritten.draft_target);
            receipt.submission.clone_from(&rewritten.submission);
            receipt
                .expected_write_paths
                .clone_from(&rewritten.expected_write_paths);
            if receipt != rewritten {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "relocation changed receipt identity or state",
                ));
            }
            let after = receipt.body()?;
            if after != before {
                changes.push((receipt.id, before, after));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        store
            .relocate_receipt_bodies(&changes)
            .map_err(io::Error::other)
    }
    pub fn replay(&self) -> io::Result<Vec<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(Vec::new());
        };
        store
            .receipt_snapshots()
            .map_err(io::Error::other)?
            .into_iter()
            .map(AcceptedMessage::decode)
            .collect()
    }
    /// Every receipt ever accepted, oldest first, claimed or not.
    pub fn all(&self) -> io::Result<Vec<AcceptedMessage>> {
        self.replay()
    }

    /// Look up one receipt by id regardless of lifecycle state (queued,
    /// running, backing off, completed, or dead).
    pub fn get(&self, id: &str) -> io::Result<Option<AcceptedMessage>> {
        let Some(store) = self.store(false)? else {
            return Ok(None);
        };
        Self::get_in_store(&store, id)
    }

    /// Look up the latest non-cancelled receipt scoped to `router_session_id`
    /// matching either canonical `dispatch_identity` or caller `request_id`.
    pub fn find_by_dispatch_identity(
        &self,
        router_session_id: &str,
        dispatch_identity: Option<&str>,
        dispatch_request_id: Option<&str>,
    ) -> io::Result<Option<AcceptedMessage>> {
        if dispatch_identity.is_none() && dispatch_request_id.is_none() {
            return Ok(None);
        }

        let Some(store) = self.store(false)? else {
            return Ok(None);
        };
        store
            .receipt_for_dispatch(
                router_session_id,
                dispatch_identity,
                dispatch_request_id,
            )
            .map_err(io::Error::other)?
            .map(AcceptedMessage::decode)
            .transpose()
    }

    /// Accept `text` for `session_id` and return the receipt.
    ///
    /// This is the only write the busy path performs: one transaction, no
    /// session state touched.
    pub fn accept(
        &self,
        session_hint: Option<&str>,
        text: &str,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        self.accept_inner(AcceptReceiptRequest {
            session_hint,
            text,
            strict_target: false,
            dispatch_request_id: None,
            target: None,
            origin: DispatchOrigin::default(),
            submission: None,
            now_ms,
        })
    }

    /// Accept `text` with explicit cold-start draft intent (origin, workspace,
    /// role) or strict session targeting.
    pub fn accept_with_target(
        &self,
        session_hint: Option<&str>,
        text: &str,
        strict_target: bool,
        target: Option<DraftTarget>,
        dispatch_request_id: Option<&str>,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        self.accept_inner(AcceptReceiptRequest {
            session_hint,
            text,
            strict_target,
            dispatch_request_id,
            target,
            origin: DispatchOrigin::default(),
            submission: None,
            now_ms,
        })
    }

    /// Accept a structured [`PromptSubmission`] with explicit cold-start draft
    /// intent or strict session targeting.
    pub fn accept_with_submission(
        &self,
        session_hint: Option<&str>,
        submission: PromptSubmission,
        strict_target: bool,
        target: Option<DraftTarget>,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        let text = receipt_text_for_submission(&submission);
        self.accept_inner(AcceptReceiptRequest {
            session_hint,
            text: &text,
            strict_target,
            dispatch_request_id: None,
            target,
            origin: DispatchOrigin::default(),
            submission: Some(submission),
            now_ms,
        })
    }

    /// Accept `text` strictly bound to an existing Worker `worker_id`.
    ///
    /// Unlike [`Self::accept`], `strict_target = true` forbids the scheduler
    /// from falling back to a freshly spawned background Home session if
    /// `worker_id` is deleted before execution.
    pub fn accept_strict(
        &self,
        worker_id: &str,
        text: &str,
        dispatch_request_id: Option<&str>,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        self.accept_inner(AcceptReceiptRequest {
            session_hint: Some(worker_id),
            text,
            strict_target: true,
            dispatch_request_id,
            target: None,
            origin: DispatchOrigin::default(),
            submission: None,
            now_ms,
        })
    }

    /// Accept `text` strictly bound to `worker_id` while atomically persisting
    /// the originating Router/question/dispatch identity alongside the receipt.
    pub fn accept_strict_with_origin(
        &self,
        worker_id: &str,
        text: &str,
        dispatch_request_id: Option<&str>,
        origin: DispatchOrigin,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        self.accept_inner(AcceptReceiptRequest {
            session_hint: Some(worker_id),
            text,
            strict_target: true,
            dispatch_request_id,
            target: None,
            origin,
            submission: None,
            now_ms,
        })
    }

    /// Accept a structured [`PromptSubmission`] strictly bound to `worker_id`
    /// while atomically persisting dispatch lineage and propagated skills,
    /// context references, and read-only attachments.
    pub fn accept_strict_with_submission(
        &self,
        worker_id: &str,
        submission: PromptSubmission,
        dispatch_request_id: Option<&str>,
        origin: DispatchOrigin,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        let text = receipt_text_for_submission(&submission);
        self.accept_inner(AcceptReceiptRequest {
            session_hint: Some(worker_id),
            text: &text,
            strict_target: true,
            dispatch_request_id,
            target: None,
            origin,
            submission: Some(submission),
            now_ms,
        })
    }

    fn accept_inner(
        &self,
        params: AcceptReceiptRequest<'_>,
    ) -> io::Result<AcceptedMessage> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let id = new_receipt_id(params.now_ms);
        let receipt = params.into_message(id, None);
        self.save(None, &receipt)?;
        Ok(receipt)
    }

    /// Receipts accepted but not completed and not under a live lease, oldest
    /// first.
    pub fn pending(&self) -> io::Result<Vec<AcceptedMessage>> {
        self.pending_at(now_ms())
    }

    /// `pending` at a caller-supplied clock, for retries and tests.
    pub fn pending_at(&self, now_ms: u64) -> io::Result<Vec<AcceptedMessage>> {
        let mut pending: Vec<_> = self
            .active()?
            .into_iter()
            .filter(|receipt| receipt.is_claimable(now_ms))
            .collect();
        pending.sort_by_key(|receipt| receipt.created_at_ms);
        Ok(pending)
    }

    /// Receipts that remain active or need user visibility: every receipt that
    /// is neither `Completed` nor `Cancelled` (`Queued`, `Running`, `Retrying`
    /// including backoff windows, `Quarantined`, and `Dead`), sorted by
    /// `created_at_ms` ascending.
    pub fn visible(&self) -> io::Result<Vec<(AcceptedMessage, ReceiptState)>> {
        self.visible_at(now_ms())
    }

    /// `visible` at a caller-supplied clock, for deterministic tests.
    pub fn visible_at(
        &self,
        now_ms: u64,
    ) -> io::Result<Vec<(AcceptedMessage, ReceiptState)>> {
        let mut visible: Vec<(AcceptedMessage, ReceiptState)> = self
            .active()?
            .into_iter()
            .filter_map(|receipt| {
                let state = receipt.state_at(now_ms);
                (!matches!(
                    state,
                    ReceiptState::Completed | ReceiptState::Cancelled
                ))
                .then_some((receipt, state))
            })
            .collect();
        visible.sort_by_key(|(receipt, _)| receipt.created_at_ms);
        Ok(visible)
    }

    /// `pending` and `visible` evaluated together at a caller-supplied clock
    /// from the same `visible_at` snapshot, sorted by `created_at_ms`
    /// ascending.
    pub fn pending_and_visible_at(
        &self,
        now_ms: u64,
    ) -> io::Result<PendingAndVisibleReceipts> {
        let visible = self.visible_at(now_ms)?;
        let pending = visible
            .iter()
            .filter(|(receipt, _)| receipt.is_claimable(now_ms))
            .map(|(receipt, _)| receipt.clone())
            .collect();
        Ok((pending, visible))
    }

    /// Requeue a `Dead` receipt as a fresh receipt ID and atomically supersede
    /// the original dead record so it exits `visible` and cannot be retried
    /// twice across restarts or double-clicks.
    pub fn retry_dead(
        &self,
        id: &str,
        now_ms: u64,
    ) -> io::Result<Option<AcceptedMessage>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(dead) = self.get(id)?.filter(|receipt| {
            !receipt.is_assignment()
                && receipt.dead
                && !receipt.cancelled
                && receipt.completed_at_ms.is_none()
                && !receipt.needs_verification
                && receipt.failure_class != Some(FailureClass::Deterministic)
        }) else {
            return Ok(None);
        };
        let mut new_id = new_receipt_id(now_ms);
        while new_id == id {
            new_id = new_receipt_id(now_ms);
        }
        let replacement = AcceptedMessage {
            id: new_id,
            assignment_id: None,
            assignment_acknowledged: false,
            session_hint: dead.session_hint.clone(),
            text: dead.text.clone(),
            created_at_ms: now_ms,
            taken_at_ms: None,
            lease: None,
            completed_at_ms: None,
            available_at_ms: None,
            attempts: 0,
            dead: false,
            cancelled: false,
            quarantined: false,
            last_attempt_id: None,
            target_session_id: dead
                .strict_target
                .then(|| dead.session_hint.clone())
                .flatten(),
            submission_id: None,
            strict_target: dead.strict_target,
            dispatch_request_id: dead.dispatch_request_id.clone(),
            router_session_id: dead.router_session_id.clone(),
            origin_message_id: dead.origin_message_id.clone(),
            dispatch_identity: dead.dispatch_identity.clone(),
            dispatch_fingerprint: dead.dispatch_fingerprint.clone(),
            draft_target: dead.draft_target.clone(),
            failure_class: None,
            needs_verification: false,
            last_error: None,
            pending_effects: Vec::new(),
            expected_task_version: dead.expected_task_version,
            dependency: dead.dependency.clone(),
            expected_deliverables: dead.expected_deliverables.clone(),
            expected_write_paths: dead.expected_write_paths.clone(),
            submission: dead.submission.clone(),
        };
        let mut old = dead.clone();
        old.cancelled = true;
        old.lease = None;
        self.commit(&[
            ReceiptChange {
                before: Some(dead.body()?),
                after: old.snapshot()?,
            },
            ReceiptChange {
                before: None,
                after: replacement.snapshot()?,
            },
        ])?;
        Ok(Some(replacement))
    }
    /// Claim `id` for `attempt_id` until `now_ms + lease_ms`.
    ///
    /// The in-process lock serialises updates, so two callers cannot
    /// both claim the same receipt. The lease is the retry mechanism: an
    /// expired lease is claimable again, and the `attempt_id` lets only the
    /// owner complete or release it.
    pub fn take(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        lease_ms: u64,
    ) -> io::Result<Option<AcceptedMessage>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(None);
        };
        let Some(mut receipt) =
            Self::get_in_store(&store, id)?.filter(|receipt| {
                !receipt.is_assignment() && receipt.is_claimable(now_ms)
            })
        else {
            return Ok(None);
        };
        Self::take_locked_in_store(
            &store,
            &mut receipt,
            attempt_id,
            now_ms,
            lease_ms,
        )?;
        Ok(Some(receipt))
    }

    fn take_locked(
        &self,
        receipt: &mut AcceptedMessage,
        attempt_id: &str,
        now_ms: u64,
        lease_ms: u64,
    ) -> io::Result<()> {
        let store = self
            .store(true)?
            .ok_or_else(|| io::Error::other("receipt store unavailable"))?;
        Self::take_locked_in_store(
            &store, receipt, attempt_id, now_ms, lease_ms,
        )
    }

    fn take_locked_in_store(
        store: &RuntimeStore,
        receipt: &mut AcceptedMessage,
        attempt_id: &str,
        now_ms: u64,
        lease_ms: u64,
    ) -> io::Result<()> {
        let before = receipt.body()?;
        let lease_until_ms = now_ms.saturating_add(lease_ms);
        if receipt.is_assignment() {
            receipt.submission_id = None;
        }
        receipt.pending_effects.clear();
        receipt.taken_at_ms.get_or_insert(now_ms);
        receipt.available_at_ms = None;
        receipt.attempts = receipt.attempts.saturating_add(1);
        receipt.last_attempt_id = Some(attempt_id.to_owned());
        receipt.lease = Some(Box::new(Lease {
            attempt_id: attempt_id.to_owned(),
            expires_at_ms: lease_until_ms,
        }));

        Self::save_in_store(store, Some(before), receipt)
    }
    /// Persist the target engine session and submission id for an active claim
    /// before execution begins, so recovery can check committed engine state.
    pub fn bind(
        &self,
        id: &str,
        attempt_id: &str,
        session_id: &str,
        submission_id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || receipt.lease.as_ref().map(|l| l.attempt_id.as_str())
                != Some(attempt_id)
        {
            return Ok(false);
        }
        if receipt.is_assignment() {
            if receipt.session_hint.as_deref() != Some(session_id)
                || submission_id.trim().is_empty()
                || receipt
                    .lease
                    .as_ref()
                    .is_none_or(|l| l.expires_at_ms <= now_ms)
            {
                return Ok(false);
            }
            if let Some(bound) = receipt.submission_id.as_deref() {
                return Ok(bound == submission_id);
            }
        }
        let before = receipt.body()?;
        receipt.target_session_id = Some(session_id.to_owned());
        receipt.submission_id = Some(submission_id.to_owned());
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Extend an active claim lease while a long turn is still running.
    /// Only the current lease owner may renew it.
    pub fn renew_lease(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        lease_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || receipt.lease.as_ref().map(|l| l.attempt_id.as_str())
                != Some(attempt_id)
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        if let Some(lease) = receipt.lease.as_mut() {
            lease.expires_at_ms =
                lease.expires_at_ms.max(now_ms.saturating_add(lease_ms));
        }
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Explicitly cancel a queued or active receipt so it will never be
    /// claimed again. Already-completed or dead receipts return `Ok(false)`.
    pub fn cancel(&self, id: &str, _now_ms: u64) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.cancelled = true;
        receipt.lease = None;
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Mark an already-committed receipt complete during crash recovery even if
    /// its lease has since expired or it was quarantined by later corruption.
    pub fn complete_reconciled(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.needs_verification
            || receipt.last_attempt_id.as_deref() != Some(attempt_id)
            || (receipt.is_assignment() && receipt.submission_id.is_none())
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.completed_at_ms = Some(now_ms);
        receipt.lease = None;
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Cold-boot lease release that protects receipts bound to sessions in
    /// `protected_sessions` (such as sessions suspended in
    /// [`crate::TurnState::WaitingForUser`] awaiting a persisted user card), so
    /// restarts never auto-requeue or drop user approval/disambiguation gates.
    pub fn release_uncommitted_leases_except(
        &self,
        now_ms: u64,
        protected_sessions: &BTreeSet<String>,
    ) -> io::Result<Vec<String>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let receipts = self.active()?;
        let mut entries = Vec::new();
        let mut released_ids = Vec::new();
        for receipt in receipts {
            let protected = receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref())
                .is_some_and(|sid| protected_sessions.contains(sid));
            // Assignment recovery must first prove whether the SQL-bound
            // attempt reached execution or has an unresolved effect.
            if protected || receipt.is_assignment() {
                continue;
            }
            if receipt.completed_at_ms.is_none()
                && !receipt.dead
                && !receipt.cancelled
                && !receipt.quarantined
                && !receipt.needs_verification
                && let Some(lease) = &receipt.lease
                && lease.expires_at_ms > now_ms
            {
                released_ids.push(receipt.id.clone());
                let before = receipt.body()?;
                let mut after = receipt;
                after.release_attempt(now_ms, 0, false);
                entries.push(ReceiptChange {
                    before: Some(before),
                    after: after.snapshot()?,
                });
            }
        }
        if !entries.is_empty() {
            self.commit(&entries)?;
        }
        Ok(released_ids)
    }

    /// Mark the receipt complete. Only the current lease owner can complete it.
    pub fn complete(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        self.finish(id, attempt_id, now_ms, true, 0, false)
    }

    /// Drop the lease so the receipt can be claimed again after
    /// `retry_after_ms`. Only the current lease owner can release it.
    pub fn release(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        retry_after_ms: u64,
    ) -> io::Result<bool> {
        self.finish(id, attempt_id, now_ms, false, retry_after_ms, false)
    }

    /// Drop the lease and roll back this claim's attempt increment for an
    /// ordinary (non-assignment) receipt when the host verified execution never
    /// started and produced zero side effects.
    ///
    /// Enforces an exact `(id, attempt_id)` active-lease fence, preserves any
    /// prior real attempt count (`attempts - 1`), refuses receipts with
    /// recorded effects or verification holds, and honors `retry_after_ms` for
    /// bounded backoff.
    pub fn release_unstarted(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        retry_after_ms: u64,
    ) -> io::Result<Option<ReceiptState>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(None);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(None);
        };
        if receipt.is_assignment()
            || receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || !receipt.pending_effects.is_empty()
            || receipt.attempts == 0
            || receipt
                .lease
                .as_ref()
                .map(|lease| lease.attempt_id.as_str())
                != Some(attempt_id)
        {
            return Ok(None);
        }
        let before = receipt.body()?;
        receipt.release_attempt(now_ms, retry_after_ms, true);
        let next_state = receipt.state_at(now_ms);
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(Some(next_state))
    }

    /// Bury the receipt after the retry budget ran out. The record stays in
    /// the store for inspection; it is never claimed again.
    pub fn give_up(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        self.finish(id, attempt_id, now_ms, false, 0, true)
    }

    /// Bury the receipt atomically with its failure classification and replay-block note.
    pub fn give_up_with_note(
        &self,
        id: &str,
        attempt_id: &str,
        note: RetryBlockNote,
        _now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || receipt
                .lease
                .as_ref()
                .map(|lease| lease.attempt_id.as_str())
                != Some(attempt_id)
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.dead = true;
        receipt.lease = None;
        receipt.failure_class = Some(note.failure_class);
        receipt.needs_verification = note.needs_verification;
        receipt.last_error = (!note.error.is_empty()).then_some(note.error);
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Record a non-readonly external action right before executing it inside `attempt_id`.
    pub fn record_effect_dispatched(
        &self,
        id: &str,
        attempt_id: &str,
        effect: PendingExternalEffect,
        _now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || receipt
                .lease
                .as_ref()
                .map(|lease| lease.attempt_id.as_str())
                != Some(attempt_id)
            || effect.call_id.is_empty()
            || (receipt.is_assignment() && effect.attempt_id != attempt_id)
            || receipt
                .pending_effects
                .iter()
                .any(|item| item.call_id == effect.call_id)
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.pending_effects.push(effect);
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Settle only the mutating invocation recorded before this call ran.
    pub fn record_effect_settled(
        &self,
        id: &str,
        attempt_id: &str,
        call_id: &str,
        tool_name: &str,
        outcome: EffectOutcome,
        _now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.cancelled
            || receipt.last_attempt_id.as_deref() != Some(attempt_id)
            || !receipt.pending_effects.iter().any(|e| {
                e.attempt_id == attempt_id
                    && e.call_id == call_id
                    && e.tool_name == tool_name
                    && e.outcome != EffectOutcome::Applied
                    && e.outcome != outcome
            })
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        if let Some(effect) =
            receipt.pending_effects.iter_mut().rev().find(|e| {
                e.attempt_id == attempt_id
                    && e.call_id == call_id
                    && e.tool_name == tool_name
            })
        {
            effect.outcome = outcome;
        }
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }

    /// Bury an uncompleted receipt immediately as `Dead + needs_verification = true`
    /// regardless of lease expiry (e.g. cold boot or stale crash recovery).
    pub fn bury_needs_verification(
        &self,
        id: &str,
        error: &str,
        _now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut receipt) = self.get(id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some() || receipt.cancelled {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.dead = true;
        receipt.lease = None;
        receipt.failure_class.get_or_insert(FailureClass::Transient);
        receipt.needs_verification = true;
        receipt.last_error = (!error.is_empty()).then(|| error.to_owned());
        self.save(Some(before), &receipt)?;
        Ok(true)
    }

    /// Mark an uncompleted receipt as requiring verification after an external
    /// probe stays unknown, atomically clearing any active lease while
    /// preserving recorded attempts and pending effects.
    pub fn mark_needs_verification(
        &self,
        id: &str,
        error: &str,
        _now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut receipt) = self.get(id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some() || receipt.cancelled {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.lease = None;
        receipt.failure_class.get_or_insert(FailureClass::Transient);
        receipt.needs_verification = true;
        receipt.last_error = (!error.is_empty()).then(|| error.to_owned());
        self.save(Some(before), &receipt)?;
        Ok(true)
    }

    /// Mark a dead or in-flight receipt completed after external verification or delivery retry.
    pub fn resolve_dead_verified_complete(
        &self,
        id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut receipt) = self.get(id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some() || receipt.cancelled {
            return Ok(false);
        }
        let before = receipt.body()?;
        receipt.completed_at_ms = Some(now_ms);
        receipt.dead = false;
        receipt.needs_verification = false;
        receipt.lease = None;
        self.save(Some(before), &receipt)?;
        Ok(true)
    }

    fn finish(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        completed: bool,
        retry_after_ms: u64,
        dead: bool,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(store) = self.store(false)? else {
            return Ok(false);
        };
        let Some(mut receipt) = Self::get_in_store(&store, id)? else {
            return Ok(false);
        };
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
        {
            return Ok(false);
        }
        if receipt
            .lease
            .as_ref()
            .map(|lease| lease.attempt_id.as_str())
            != Some(attempt_id)
        {
            return Ok(false);
        }
        let before = receipt.body()?;
        if completed {
            receipt.completed_at_ms = Some(now_ms);
            receipt.lease = None;
        } else if dead {
            receipt.dead = true;
            receipt.lease = None;
        } else {
            receipt.release_attempt(
                now_ms,
                retry_after_ms,
                receipt.is_assignment() && receipt.submission_id.is_none(),
            );
        }
        Self::save_in_store(&store, Some(before), &receipt)?;
        Ok(true)
    }
}
fn receipt_text_for_submission(submission: &PromptSubmission) -> String {
    let trimmed = submission.text.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    if let Some(display) = submission
        .display_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return display.to_owned();
    }
    if let Some(skill) = submission.skills.first() {
        let label = skill.display_label.trim();
        if !label.is_empty() {
            return format!("/{label}");
        }
        let id = skill.skill_id.trim();
        if !id.is_empty() {
            return format!("/skill:{id}");
        }
    }
    if let Some(att) = submission.attachments.first() {
        let name = att.display_name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        let path_text = att.path.display().to_string();
        if !path_text.trim().is_empty() {
            return path_text;
        }
    }
    if let Some(reference) = submission.references.first() {
        let label = reference.summary_label();
        let label = label.trim();
        if !label.is_empty() {
            return format!("@{label}");
        }
    }
    if let Some(quote) = submission.quote.as_ref() {
        let excerpt = quote.excerpt.trim();
        if !excerpt.is_empty() {
            return format!("> {excerpt}");
        }
        if let Some(summary) = quote
            .attachment_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("> {summary}");
        }
        if let Some(preview_name) = quote
            .preview_image
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
        {
            return format!("> [{preview_name}]");
        }
    }
    String::new()
}

fn new_receipt_id(now_ms: u64) -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("accepted-{now_ms:x}-{random:016x}")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
#[cfg(test)]
#[path = "acceptance_tests.rs"]
mod tests;

#[cfg(test)]
mod assignment_tests;
