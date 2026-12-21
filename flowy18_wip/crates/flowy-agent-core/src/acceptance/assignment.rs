//! Journal operations reserved for explicitly authorized Router assignments.
//! The host owns the durable assignment record and validates it before every
//! claim. An absent journal entry alone never authorizes a new acceptance.

use std::collections::BTreeSet;
use std::io;
use std::sync::PoisonError;

use serde::{Deserialize, Serialize};

use crate::retry_policy::{RetrySafetyDecision, evaluate_retry_safety};

use super::{
    AcceptReceiptRequest, AcceptanceQueue, AcceptedMessage, DispatchOrigin,
    JournalEntry, PromptSubmission, fs, new_receipt_id,
    receipt_text_for_submission, replay_bytes,
};

pub(super) const PREFIX: &str = "assignment-accepted-";

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn invalid_journal() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "ambiguous or damaged assignment journal",
    )
}

/// A separate event keeps pre-assignment readers from executing it as ordinary
/// work, even when they cannot open the current runtime database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AssignmentAcceptance {
    pub(super) id: String,
    assignment_id: String,
    worker_id: String,
    submission: PromptSubmission,
    origin: DispatchOrigin,
    pub(super) at_ms: u64,
}

impl AssignmentAcceptance {
    fn valid(&self) -> bool {
        self.id.starts_with(PREFIX)
            && valid_key(&self.assignment_id)
            && valid_key(&self.worker_id)
            && self
                .origin
                .dispatch_identity
                .as_deref()
                .and_then(|value| value.strip_prefix("req:"))
                == Some(self.assignment_id.as_str())
            && !self.submission.is_empty()
            && self.origin.expected_task_version.is_some_and(|v| v > 0)
            && [
                self.origin.router_session_id.as_deref(),
                self.origin.origin_message_id.as_deref(),
                self.origin.dispatch_fingerprint.as_deref(),
            ]
            .into_iter()
            .all(|value| value.is_some_and(valid_key))
    }

    pub(super) fn into_receipt(self) -> AcceptedMessage {
        let invalid = !self.valid();
        let text = receipt_text_for_submission(&self.submission);
        let mut receipt = AcceptReceiptRequest {
            session_hint: Some(&self.worker_id),
            text: &text,
            strict_target: true,
            dispatch_request_id: Some(&self.assignment_id),
            target: None,
            origin: self.origin,
            submission: Some(self.submission),
            now_ms: self.at_ms,
        }
        .into_message(self.id, Some(self.assignment_id.clone()));
        receipt.quarantined = invalid;
        receipt
    }
}

impl AcceptedMessage {
    pub(super) fn acknowledgement_entry(&self) -> io::Result<JournalEntry> {
        Ok(JournalEntry::AssignmentAcknowledged {
            id: self.id.clone(),
            assignment_id: self
                .assignment_id
                .clone()
                .ok_or_else(invalid_journal)?,
        })
    }

    /// Includes damaged reserved identifiers so they cannot enter ordinary
    /// claim or retry paths even if the assignment marker was lost.
    #[must_use]
    pub fn is_assignment(&self) -> bool {
        self.assignment_id.is_some() || self.id.starts_with(PREFIX)
    }

    pub(super) fn assignment_acceptance(
        &self,
    ) -> io::Result<AssignmentAcceptance> {
        let event = AssignmentAcceptance {
            id: self.id.clone(),
            assignment_id: self
                .assignment_id
                .clone()
                .ok_or_else(invalid_journal)?,
            worker_id: self.session_hint.clone().ok_or_else(invalid_journal)?,
            submission: self.submission.clone().ok_or_else(invalid_journal)?,
            origin: DispatchOrigin {
                router_session_id: self.router_session_id.clone(),
                origin_message_id: self.origin_message_id.clone(),
                dispatch_identity: self.dispatch_identity.clone(),
                dispatch_fingerprint: self.dispatch_fingerprint.clone(),
                expected_task_version: self.expected_task_version,
                dependency: self.dependency.clone(),
                expected_deliverables: self.expected_deliverables.clone(),
                expected_write_paths: self.expected_write_paths.clone(),
            },
            at_ms: self.created_at_ms,
        };
        if !event.valid()
            || self.quarantined
            || self.session_hint != self.target_session_id
        {
            return Err(invalid_journal());
        }
        Ok(event)
    }
}

impl AcceptanceQueue {
    /// Call only after the host has durably accounted for this exact terminal
    /// receipt. Until then even old completions must survive journal compaction.
    /// A repeated acknowledgement succeeds without appending another record.
    pub fn acknowledge_assignment(
        &self,
        receipt: &AcceptedMessage,
    ) -> io::Result<bool> {
        let Some(key) = receipt.assignment_id.as_deref() else {
            return Ok(false);
        };
        if receipt.dead
            || (!receipt.cancelled && receipt.completed_at_ms.is_none())
        {
            return Ok(false);
        }
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut current) = self.assignment_locked(key, false)? else {
            return Ok(false);
        };
        let acknowledged = current.assignment_acknowledged;
        current.assignment_acknowledged = receipt.assignment_acknowledged;
        if &current != receipt {
            return Ok(false);
        }
        if !acknowledged {
            self.append_locked(&receipt.acknowledgement_entry()?)?;
            self.maybe_compact_after_terminal();
        }
        Ok(true)
    }

    /// Only the holder of a fresh, persisted assignment reservation may call
    /// this. Recovery must use [`Self::find_assignment`] because compaction may
    /// already have removed an older terminal receipt.
    pub fn accept_assignment(
        &self,
        assignment_id: &str,
        worker_id: &str,
        submission: PromptSubmission,
        origin: DispatchOrigin,
        now_ms: u64,
    ) -> io::Result<AcceptedMessage> {
        let event = AssignmentAcceptance {
            id: format!("assignment-{}", new_receipt_id(now_ms)),
            assignment_id: assignment_id.to_owned(),
            worker_id: worker_id.to_owned(),
            submission,
            origin,
            at_ms: now_ms,
        };
        if !event.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "incomplete assignment origin",
            ));
        }
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(receipt) = self.assignment_locked(assignment_id, true)? {
            let prior = receipt.assignment_acceptance()?;
            if prior.worker_id != worker_id
                || prior.origin != event.origin
                || prior.submission != event.submission
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "assignment intent changed",
                ));
            }
            return Ok(receipt);
        }
        self.append_locked(&JournalEntry::AssignmentAccepted(Box::new(
            event.clone(),
        )))?;
        Ok(event.into_receipt())
    }

    /// Missing files, incomplete tails, duplicate receipts, or invalid records
    /// are errors. No match in a readable journal still requires host review.
    pub fn find_assignment(
        &self,
        assignment_id: &str,
    ) -> io::Result<Option<AcceptedMessage>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.assignment_locked(assignment_id, false)
    }

    fn assignment_locked(
        &self,
        assignment_id: &str,
        fresh_reservation: bool,
    ) -> io::Result<Option<AcceptedMessage>> {
        if !valid_key(assignment_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid assignment id",
            ));
        }
        Ok(self
            .checked_receipts_locked(fresh_reservation)?
            .into_iter()
            .find(|receipt| {
                receipt.assignment_id.as_deref() == Some(assignment_id)
            }))
    }

    pub(super) fn receipts_for_update_locked(
        &self,
        id: &str,
    ) -> io::Result<Vec<AcceptedMessage>> {
        if id.starts_with(PREFIX) {
            self.checked_receipts_locked(false)
        } else {
            Ok(self.replay_detailed_locked()?.0)
        }
    }

    fn checked_receipts_locked(
        &self,
        fresh_reservation: bool,
    ) -> io::Result<Vec<AcceptedMessage>> {
        let bytes = match fs::read(Self::path(&self.root)) {
            Err(error)
                if fresh_reservation
                    && error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(Vec::new());
            }
            result => result?,
        };
        // The ordinary replay path deliberately tolerates a torn tail. An
        // incomplete journal cannot establish uniqueness across a crash.
        if !bytes.ends_with(b"\n") || std::str::from_utf8(&bytes).is_err() {
            return Err(invalid_journal());
        }
        let (receipts, by_id, _, _, _, damaged) = replay_bytes(&bytes);
        if damaged || receipts.len() != by_id.len() {
            return Err(invalid_journal());
        }
        let mut seen = BTreeSet::new();
        for receipt in receipts.iter().filter(|receipt| receipt.is_assignment())
        {
            if receipt.quarantined
                || receipt.session_hint != receipt.target_session_id
                || !seen.insert(
                    receipt
                        .assignment_id
                        .as_deref()
                        .ok_or_else(invalid_journal)?,
                )
            {
                return Err(invalid_journal());
            }
        }
        Ok(receipts)
    }

    /// The host must first check the database binding, version and authority.
    /// Re-check both journal identities under the same lock as the lease.
    pub fn take_assignment(
        &self,
        assignment_id: &str,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
        lease_ms: u64,
    ) -> io::Result<Option<AcceptedMessage>> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut receipt) = self.assignment_locked(assignment_id, false)?
        else {
            return Ok(None);
        };
        if receipt.id != id
            || !receipt.is_claimable(now_ms)
            || !valid_key(attempt_id)
            || receipt.last_attempt_id.as_deref() == Some(attempt_id)
            || !matches!(
                evaluate_retry_safety(
                    None,
                    None,
                    &receipt.pending_effects,
                    None
                ),
                RetrySafetyDecision::SafeRetry
            )
            || lease_ms == 0
        {
            return Ok(None);
        }
        self.take_locked(&mut receipt, attempt_id, now_ms, lease_ms)?;
        Ok(Some(receipt))
    }

    /// The host verified that this claim never reached execution. A failed
    /// execution instead uses [`Self::release`] and retains its retry cost.
    pub fn release_unstarted_assignment(
        &self,
        id: &str,
        attempt_id: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        let lock = self.queue_lock();
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let receipts = self.receipts_for_update_locked(id)?;
        if !receipts.iter().any(|r| {
            r.id == id
                && r.assignment_id.is_some()
                && !r.cancelled
                && !r.dead
                && r.completed_at_ms.is_none()
                && r.pending_effects.is_empty()
                && !r.needs_verification
                && r.lease
                    .as_ref()
                    .is_some_and(|lease| lease.attempt_id == attempt_id)
        }) {
            return Ok(false);
        }
        self.append_locked(&JournalEntry::Released {
            id: id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            retry_after_ms: 0,
            unstarted: true,
            at_ms: now_ms,
        })?;
        Ok(true)
    }
}
