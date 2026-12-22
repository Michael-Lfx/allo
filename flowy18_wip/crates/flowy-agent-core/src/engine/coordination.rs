//! Router and Worker coordination ledger for `Engine`.
//!
//! Manages follow-up queues, question results, dispatch idempotency,
//! receipt attribution, pending interactive cards, target locks, and work
//! corrections. Does not run turns or manage run fences.

use super::{Engine, EnqueueOutcome, MAX_DISPATCH_REQUESTS, RunError, now_ms};
use crate::session::{
    DispatchRecord, PendingCard, PendingCardResolution, PendingRouterFollowup,
    ScopedFileEditLock, SessionRecord, SubmissionAttribution, TurnScope,
    TurnState, WorkContract, WorkspaceTargetCandidate,
};
use crate::types::{MessageSource, Role};

impl Engine {
    /// Atomically enqueue a durable FIFO user follow-up onto a busy Router
    /// session, idempotent by `submission_id` and bounded by `max_len`.
    pub fn enqueue_router_followup(
        &self,
        router_id: &str,
        item: PendingRouterFollowup,
        max_len: usize,
    ) -> Result<EnqueueOutcome, RunError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(record) = inner.index.get_mut(router_id) else {
            return Err(RunError::NotFound(router_id.to_owned()));
        };
        let already_in_history = record
            .messages
            .iter()
            .any(|msg| msg.role == Role::User && msg.id == item.submission_id);
        let already_queued = record
            .pending_router_followups
            .iter()
            .any(|existing| existing.submission_id == item.submission_id);
        if already_in_history || already_queued {
            return Ok(EnqueueOutcome::Duplicate);
        }
        if record.pending_router_followups.len() >= max_len {
            return Ok(EnqueueOutcome::QueueFull);
        }
        let prev_updated = record.updated_at;
        record.pending_router_followups.push(item);
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.pending_router_followups.pop();
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(RunError::Storage(error));
        }
        drop(inner);
        Ok(EnqueueOutcome::Enqueued)
    }

    /// Peek the oldest durable follow-up queued on `router_id` without removing it.
    #[must_use]
    pub fn peek_router_followup(
        &self,
        router_id: &str,
    ) -> Option<PendingRouterFollowup> {
        self.with_session(router_id, |rec| {
            rec.pending_router_followups.first().cloned()
        })
        .flatten()
    }

    /// Atomically removes one queued durable follow-up matching `submission_id`
    /// from `router_id` and persists the session index. Returns `Ok(None)` when
    /// the session or follow-up is no longer present (e.g. already dispatched
    /// or cancelled), and rolls back in-memory state if persistence fails.
    pub fn remove_router_followup(
        &self,
        router_id: &str,
        submission_id: &str,
    ) -> Result<Option<PendingRouterFollowup>, RunError> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(None);
        };
        let Some(pos) = record
            .pending_router_followups
            .iter()
            .position(|item| item.submission_id == submission_id)
        else {
            return Ok(None);
        };
        let prev_updated = record.updated_at;
        let removed = record.pending_router_followups.remove(pos);
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.pending_router_followups.insert(pos, removed);
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(RunError::Storage(error));
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Atomically updates the persisted [`TurnScope`] on one queued Router
    /// follow-up after explicit user reconfirmation, rolling back in-memory
    /// state if persistence fails.
    pub fn update_router_followup_scope(
        &self,
        router_id: &str,
        submission_id: &str,
        scope: TurnScope,
    ) -> Result<bool, RunError> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(false);
        };
        let Some(pos) = record
            .pending_router_followups
            .iter()
            .position(|item| item.submission_id == submission_id)
        else {
            return Ok(false);
        };
        let prev_scope =
            record.pending_router_followups[pos].turn_scope.clone();
        let prev_updated = record.updated_at;
        record.pending_router_followups[pos].turn_scope = Some(scope);
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                if let Some(item) = record.pending_router_followups.get_mut(pos)
                {
                    item.turn_scope = prev_scope;
                }
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(RunError::Storage(error));
        }
        drop(inner);
        Ok(true)
    }

    /// Mutate `open_goals` on `router_id` and persist when `update` returns true.
    ///
    /// The closure must only change `open_goals`. A failed save restores that field.
    pub fn update_open_goals(
        &self,
        router_id: &str,
        update: impl FnOnce(&mut SessionRecord) -> bool,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {router_id} not found"),
            ));
        };
        let previous = record.open_goals.clone();
        let previous_updated = record.updated_at;
        if !update(record) {
            record.open_goals = previous;
            return Ok(false);
        }
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.open_goals = previous;
                record.updated_at = previous_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Return all durable FIFO follow-ups currently queued on `router_id`.
    #[must_use]
    pub fn pending_router_followups(
        &self,
        router_id: &str,
    ) -> Vec<PendingRouterFollowup> {
        self.with_session(router_id, |rec| rec.pending_router_followups.clone())
            .unwrap_or_default()
    }

    /// Persist a Worker's settled conclusion (`body`, sources, timestamp,
    /// missing items, artifact references, and `origin_message_id`) onto the
    /// parent Router's durable session record.
    ///
    /// Returns `Ok(true)` if inserted or updated, or `Ok(false)` when ignored
    /// as a duplicate replay or stale lower `contract_revision`.
    pub fn record_question_result(
        &self,
        router_id: &str,
        incoming: crate::session::QuestionResultRecord,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(false);
        };
        let slot = record.question_results.iter().position(|existing| {
            if incoming.result_key.starts_with("paste:")
                || existing.result_key.starts_with("paste:")
            {
                return existing.result_key == incoming.result_key;
            }
            match (&incoming.origin_message_id, &existing.origin_message_id) {
                (Some(in_o), Some(ex_o)) => {
                    in_o == ex_o && existing.worker_id == incoming.worker_id
                }
                (None, None) => existing.result_key == incoming.result_key,
                _ => false,
            }
        });
        let previous = record.question_results.clone();
        let mut previous_goals = None;
        let prev_updated = record.updated_at;
        let updated_at = incoming.updated_at_ms;
        let incoming_origin = incoming.origin_message_id.clone();
        if let Some(pos) = slot {
            let existing = &mut record.question_results[pos];
            if incoming.contract_revision < existing.contract_revision {
                return Ok(false);
            }
            if incoming.contract_revision == existing.contract_revision
                && incoming.result_key == existing.result_key
                && incoming.attempt_id == existing.attempt_id
                && incoming.sources == existing.sources
                && incoming.data_timestamp == existing.data_timestamp
                && incoming.missing_items == existing.missing_items
                && incoming.legacy_fallback == existing.legacy_fallback
                && incoming.submission_id == existing.submission_id
                && incoming.receipt_id == existing.receipt_id
                && incoming.body == existing.body
                && incoming.is_error == existing.is_error
                && incoming.artifact_ids == existing.artifact_ids
            {
                return Ok(false);
            }
            if existing.receipt_id != incoming.receipt_id
                && !record.open_goals.is_empty()
            {
                previous_goals = Some(record.open_goals.clone());
                for goal in &mut record.open_goals {
                    goal.retain_displaced_result(existing, &incoming);
                }
            }
            *existing = incoming;
        } else {
            record.question_results.push(incoming);
        }
        // Reclaim can replace one answer without changing its key or the
        // group's maximum revision. Only an equivalent replay (above) can
        // leave a synthesis of the previous set intact.
        if let Some(origin) = incoming_origin.as_deref() {
            for entry in &mut record.question_results {
                if entry.origin_message_id.as_deref() == Some(origin) {
                    entry.summary_body = None;
                    entry.summary_contract_revision = None;
                    entry.summary_result_keys.clear();
                }
            }
        }
        record.updated_at = std::cmp::max(record.updated_at, updated_at);
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
                if let Some(goals) = previous_goals {
                    record.open_goals = goals;
                }
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Record chat delivery outcome on `router_id` for specific `result_keys`.
    pub fn mark_question_results_delivered(
        &self,
        router_id: &str,
        result_keys: &[String],
        via_router_message: bool,
        router_reply_message_id: Option<&str>,
    ) -> std::io::Result<()> {
        if result_keys.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(());
        };
        let previous = record.question_results.clone();
        let mut changed = false;
        for entry in &mut record.question_results {
            if result_keys.iter().any(|k| k == &entry.result_key) {
                if !entry.delivered_to_chat {
                    entry.delivered_to_chat = true;
                    changed = true;
                }
                if via_router_message && !entry.delivered_via_router_message {
                    entry.delivered_via_router_message = true;
                    if let Some(mid) = router_reply_message_id {
                        entry.delivered_router_message_id =
                            Some(mid.to_owned());
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(());
        }
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Attach an optional synthesized summary to one origin question's committed
    /// results only when every covered `result_key` still matches the same
    /// `origin_message_id` and `contract_revision` and no newer revision exists.
    pub fn record_question_summary(
        &self,
        router_id: &str,
        origin_message_id: &str,
        expected_revisions: &[(String, u32)],
        summary_body: String,
    ) -> std::io::Result<bool> {
        self.save_question_summary(
            router_id,
            origin_message_id,
            expected_revisions,
            &[],
            summary_body,
        )
    }

    /// Attach an asynchronous report only if its exact inputs are current
    /// under the same lock that persists it, including same-key retries.
    pub fn record_question_summary_for_results(
        &self,
        router_id: &str,
        origin_message_id: &str,
        evidence: &[crate::session::QuestionResultRecord],
        summary_body: String,
    ) -> std::io::Result<bool> {
        let expected: Vec<_> = evidence
            .iter()
            .map(|r| (r.result_key.clone(), r.contract_revision))
            .collect();
        self.save_question_summary(
            router_id,
            origin_message_id,
            &expected,
            evidence,
            summary_body,
        )
    }

    fn save_question_summary(
        &self,
        router_id: &str,
        origin_message_id: &str,
        expected_revisions: &[(String, u32)],
        evidence: &[crate::session::QuestionResultRecord],
        summary_body: String,
    ) -> std::io::Result<bool> {
        let trimmed = summary_body.trim();
        if trimmed.is_empty() || expected_revisions.is_empty() {
            return Ok(false);
        }
        let mut inner = self.lock_inner();
        if evidence.iter().any(|r| {
            inner.index.get(&r.worker_id).is_none_or(|worker| {
                worker.root_session_id.as_deref() != Some(router_id)
                    || worker.current_task_version() != r.contract_revision
            })
        }) {
            return Ok(false);
        }
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(false);
        };
        if evidence
            .iter()
            .any(|r| !record.question_results.contains(r))
        {
            return Ok(false);
        }
        let mut expected_max_rev = 0_u32;
        let mut expected_keys = Vec::with_capacity(expected_revisions.len());
        for (result_key, expected_rev) in expected_revisions {
            let Some(found) = record
                .question_results
                .iter()
                .find(|r| &r.result_key == result_key)
            else {
                return Ok(false);
            };
            if found.origin_message_id.as_deref() != Some(origin_message_id)
                || found.contract_revision != *expected_rev
            {
                return Ok(false);
            }
            expected_max_rev = expected_max_rev.max(*expected_rev);
            expected_keys.push(result_key.clone());
        }
        expected_keys.sort();
        expected_keys.dedup();
        // Reject if any committed result under the same origin already moved
        // to a higher contract revision or arrived outside this summary batch.
        let superseded = record.question_results.iter().any(|r| {
            r.origin_message_id.as_deref() == Some(origin_message_id)
                && (r.contract_revision > expected_max_rev
                    || !expected_keys.iter().any(|k| k == &r.result_key))
        });
        if superseded {
            return Ok(false);
        }
        let Some(anchor_key) = expected_keys.first().cloned() else {
            return Ok(false);
        };
        let previous = record.question_results.clone();
        for entry in &mut record.question_results {
            if entry.origin_message_id.as_deref() != Some(origin_message_id) {
                continue;
            }
            entry.delivered_to_chat = true;
            if entry.result_key == anchor_key {
                entry.summary_body = Some(trimmed.to_owned());
                entry.summary_contract_revision = Some(expected_max_rev);
                entry.summary_result_keys.clone_from(&expected_keys);
            } else {
                entry.summary_body = None;
                entry.summary_contract_revision = None;
                entry.summary_result_keys.clear();
            }
        }
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Atomically persist an idempotency record for a Router dispatch request,
    /// evicting oldest entries once [`MAX_DISPATCH_REQUESTS`] is exceeded.
    pub fn record_dispatch_request(
        &self,
        router_id: &str,
        record: DispatchRecord,
    ) -> std::io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = inner.index.get_mut(router_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {router_id} not found"),
            )
        })?;
        let key = record.request_id.clone();
        let previous = session.dispatch_requests.insert(key.clone(), record);
        let mut evicted: Vec<(String, DispatchRecord)> = Vec::new();
        while session.dispatch_requests.len() > MAX_DISPATCH_REQUESTS {
            let Some(oldest_key) = session
                .dispatch_requests
                .iter()
                .filter(|(k, _)| *k != &key)
                .min_by_key(|(k, rec)| (rec.created_at_ms, k.as_str()))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = session.dispatch_requests.remove(&oldest_key)
            {
                evicted.push((oldest_key, removed));
            }
        }
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(session) = inner.index.get_mut(router_id) {
                if let Some(old) = previous {
                    session.dispatch_requests.insert(key, old);
                } else {
                    session.dispatch_requests.remove(&key);
                }
                for (old_k, old_v) in evicted {
                    session.dispatch_requests.insert(old_k, old_v);
                }
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Look up an existing dispatch idempotency record on `router_id`.
    #[must_use]
    pub fn lookup_dispatch_request(
        &self,
        router_id: &str,
        request_id: &str,
    ) -> Option<DispatchRecord> {
        self.with_session(router_id, |rec| {
            rec.dispatch_requests.get(request_id).cloned()
        })
        .flatten()
    }

    /// Remove any dispatch idempotency records pointing at `worker_id` (used
    /// during boot reconciliation of rolled-back empty unqueued workers).
    pub fn remove_dispatch_requests_for_worker(
        &self,
        router_id: &str,
        worker_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = inner.index.get_mut(router_id) else {
            return Ok(());
        };
        let before = session.dispatch_requests.clone();
        session
            .dispatch_requests
            .retain(|_, rec| rec.worker_id != worker_id);
        if session.dispatch_requests.len() == before.len() {
            return Ok(());
        }
        if let Err(error) = self.persist_session_locked(&inner, router_id) {
            if let Some(session) = inner.index.get_mut(router_id) {
                session.dispatch_requests = before;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Resolve the originating user prompt `submission_id` (`origin_message_id`)
    /// responsible for `submission_id` in `session_id` (tracing through
    /// `CardResume` turns back to the original question).
    #[must_use]
    pub fn origin_message_id_for_submission(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> Option<String> {
        self.with_session(session_id, |rec| {
            origin_message_id_in_record(rec, submission_id)
        })
        .flatten()
    }

    /// Look up the originating user prompt id saved when `card_id` was parked
    /// on `session_id`.
    #[must_use]
    pub fn card_origin_message_id(
        &self,
        session_id: &str,
        card_id: &str,
    ) -> Option<String> {
        self.with_session(session_id, |rec| {
            rec.card_origins.get(card_id).cloned()
        })
        .flatten()
    }

    /// Persist receipt-level attribution on a Worker session so original prompt
    /// and dispatch lineage exist prior to claim/execution and survive compaction.
    pub fn record_worker_receipt_attribution(
        &self,
        worker_id: &str,
        receipt_id: &str,
        attribution: SubmissionAttribution,
    ) -> std::io::Result<()> {
        if attribution.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(worker_id) else {
            return Ok(());
        };
        if record.receipt_attributions.get(receipt_id) == Some(&attribution) {
            return Ok(());
        }
        let prev = record
            .receipt_attributions
            .insert(receipt_id.to_owned(), attribution);
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                if let Some(old) = prev {
                    record
                        .receipt_attributions
                        .insert(receipt_id.to_owned(), old);
                } else {
                    record.receipt_attributions.remove(receipt_id);
                }
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Atomically clear all persisted pending cards on `id` and set its
    /// durable status (e.g. when explicitly cancelling or revising a parked work).
    pub fn clear_pending_cards(
        &self,
        id: &str,
        next_status: TurnState,
    ) -> std::io::Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.pending_cards.is_empty() && record.status == next_status {
            return Ok(false);
        }
        let prev_cards = record.pending_cards.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        record.pending_cards.clear();
        record.status = next_status;
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Atomically record one per-event dismissed attention key on session `id`
    /// without altering task status, outcomes, messages, or timestamps.
    pub fn dismiss_attention(
        &self,
        id: &str,
        event_key: &str,
    ) -> std::io::Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if !record.dismissed_attentions.insert(event_key.to_owned()) {
            return Ok(false);
        }
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.dismissed_attentions.remove(event_key);
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Persist a pending interactive card on `id` and transition its durable
    /// status to [`TurnState::WaitingForUser`] without acquiring a run fence.
    pub fn park_pending_card(
        &self,
        id: &str,
        card: PendingCard,
        updated_contract: Option<WorkContract>,
    ) -> std::io::Result<()> {
        self.park_pending_card_with_origin(id, card, updated_contract, None)
    }

    /// Park a pending interactive card alongside an optional originating user
    /// prompt id inside the same atomic session save.
    pub fn park_pending_card_with_origin(
        &self,
        id: &str,
        card: PendingCard,
        updated_contract: Option<WorkContract>,
        origin_message_id: Option<String>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        record.pending_cards.retain(|existing| {
            if existing.card_id() == card.card_id() {
                return false;
            }
            !matches!(
                (existing, &card),
                (
                    PendingCard::Disambiguation { prompt: a, .. },
                    PendingCard::Disambiguation { prompt: b, .. }
                ) if a == b
            )
        });
        if let Some(origin) = origin_message_id {
            record
                .card_origins
                .insert(card.card_id().to_owned(), origin);
        }
        record.pending_cards.push(card);
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Remove and return a persisted pending card by `card_id`, optionally
    /// updating `work_contract` and durable status atomically.
    pub fn take_pending_card(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let removed = record.pending_cards.remove(pos);
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        if record.pending_cards.is_empty() {
            record.status = next_status;
        }
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Atomically remove a pending card from `pending_cards` while staging its
    /// [`PendingCardResolution`] on disk until `CardResume` commits.
    pub fn begin_card_resolution(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
        selected_object_ids: Vec<String>,
    ) -> std::io::Result<Option<PendingCard>> {
        self.begin_card_resolution_with_lock(
            id,
            card_id,
            next_status,
            updated_contract,
            selected_object_ids,
            None,
        )
    }

    /// Atomically remove a pending card from `pending_cards`, record `card_id`
    /// in the durable `consumed_card_resolutions` ledger, and stage
    /// [`PendingCardResolution`] (including any [`ScopedFileEditLock`]).
    pub fn begin_card_resolution_with_lock(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
        selected_object_ids: Vec<String>,
        scoped_target_lock: Option<ScopedFileEditLock>,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Ok(None);
        }
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let removed = record.pending_cards.remove(pos);
        let origin_message_id = record.card_origins.get(card_id).cloned();
        let now = now_ms();
        record.consumed_card_resolutions.insert(card_id.to_owned());
        if let Some(ref lock) = scoped_target_lock {
            record
                .resolved_target_locks
                .insert(card_id.to_owned(), lock.clone());
            if let Some(origin) = origin_message_id.as_ref() {
                record
                    .resolved_target_locks
                    .insert(origin.clone(), lock.clone());
            }
        }
        let staged = PendingCardResolution {
            card: removed.clone(),
            previous_contract: prev_contract.clone(),
            selected_object_ids,
            origin_message_id,
            scoped_target_lock,
            created_at_ms: now,
        };
        record
            .pending_card_resolutions
            .retain(|item| item.card.card_id() != card_id);
        record.pending_card_resolutions.push(staged.clone());
        if record.pending_cards.is_empty() {
            record.pending_card_resolution = Some(staged);
            record.status = next_status;
        }
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        record.updated_at = now;
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Permanently dismiss a pending card (e.g. user clicked "暂不执行" on a
    /// Disambiguation card) without staging a crash-resume record.
    pub fn dismiss_pending_card(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Ok(None);
        }
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let prev_origins = record.card_origins.clone();
        let removed = record.pending_cards.remove(pos);
        record.consumed_card_resolutions.insert(card_id.to_owned());
        record.resolved_target_locks.remove(card_id);
        record.card_origins.remove(card_id);
        record
            .pending_card_resolutions
            .retain(|item| item.card.card_id() != card_id);
        if record
            .pending_card_resolution
            .as_ref()
            .is_some_and(|item| item.card.card_id() == card_id)
        {
            record.pending_card_resolution = None;
        }
        let now = now_ms();
        if record.pending_cards.is_empty() && !record.status.is_busy() {
            record.status = next_status;
        }
        record.updated_at = now;
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
                record.card_origins = prev_origins;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Roll back a staged card resolution after an in-process resume submit
    /// error, re-parking `card` in `WaitingForUser` state cleanly.
    pub fn abort_card_resolution(
        &self,
        id: &str,
        card: PendingCard,
        previous_contract: Option<WorkContract>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let cid = card.card_id().to_owned();
        record.consumed_card_resolutions.remove(&cid);
        record.resolved_target_locks.remove(&cid);
        let removed_multi_origin = record
            .pending_card_resolutions
            .iter()
            .position(|item| item.card.card_id() == cid)
            .map(|pos| record.pending_card_resolutions.remove(pos))
            .and_then(|item| item.origin_message_id);
        let removed_single_origin = if record
            .pending_card_resolution
            .as_ref()
            .is_some_and(|item| item.card.card_id() == cid)
        {
            record
                .pending_card_resolution
                .take()
                .and_then(|item| item.origin_message_id)
        } else {
            None
        };
        if let Some(origin) = removed_multi_origin.or(removed_single_origin) {
            record.resolved_target_locks.remove(&origin);
            record.card_origins.entry(cid).or_insert(origin);
        }
        record
            .pending_cards
            .retain(|existing| existing.card_id() != card.card_id());
        record.pending_cards.push(card);
        if let Some(contract) = previous_contract {
            record.work_contract = Some(contract);
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Restore interrupted staged card resolutions back into `pending_cards`
    /// (`WaitingForUser`) when auto-resume is inapplicable or unsafe.
    pub fn restore_pending_card_resolution(
        &self,
        id: &str,
    ) -> std::io::Result<Option<PendingCardResolution>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let mut staged_list = Vec::new();
        if let Some(single) = record.pending_card_resolution.clone() {
            staged_list.push(single);
        }
        for entry in &record.pending_card_resolutions {
            if !staged_list
                .iter()
                .any(|s| s.card.card_id() == entry.card.card_id())
            {
                staged_list.push(entry.clone());
            }
        }
        let Some(first_staged) = staged_list.first().cloned() else {
            return Ok(None);
        };
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_single = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        record.pending_card_resolution = None;
        record.pending_card_resolutions.clear();
        for staged in &staged_list {
            let cid = staged.card.card_id().to_owned();
            record.consumed_card_resolutions.remove(&cid);
            record.resolved_target_locks.remove(&cid);
            if let Some(origin) = &staged.origin_message_id {
                record.resolved_target_locks.remove(origin);
                record
                    .card_origins
                    .entry(cid)
                    .or_insert_with(|| origin.clone());
            }
            record
                .pending_cards
                .retain(|existing| existing.card_id() != staged.card.card_id());
            record.pending_cards.push(staged.card.clone());
            if let Some(contract) = &staged.previous_contract {
                record.work_contract = Some(contract.clone());
            }
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_single;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(first_staged))
    }

    /// Persist verified workspace regular-file candidates (`candidate_id` -> entry)
    /// onto `id` (Worker or Router) atomically.
    pub fn record_target_candidates(
        &self,
        id: &str,
        candidates: Vec<WorkspaceTargetCandidate>,
    ) -> std::io::Result<()> {
        if candidates.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.target_candidates.clone();
        for cand in candidates {
            record
                .target_candidates
                .insert(cand.candidate_id.clone(), cand);
        }
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.target_candidates = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist a host single-file edit target lock on a constrained Worker session.
    pub fn set_scoped_target_lock(
        &self,
        id: &str,
        target_lock: Option<ScopedFileEditLock>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.scoped_target_lock.clone();
        record.scoped_target_lock = target_lock;
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.scoped_target_lock = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist initial task version (`v1` or normalized) on a newly created Worker.
    pub fn initialize_worker_task_version(
        &self,
        worker_id: &str,
        version: u32,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev = record.active_task_version;
        record.active_task_version = Some(version.max(1));
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.active_task_version = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist or update single-predecessor dependency metadata on a Worker.
    pub fn set_work_dependency(
        &self,
        worker_id: &str,
        dependency: Option<crate::WorkDependencySpec>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev = record.dependency.clone();
        record.dependency = dependency;
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.dependency = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Roll back an uncommitted per-turn delivery commit and clear transient
    /// completion/error state when pre-commit dependency validation triggers
    /// a clean host re-run against a newer predecessor version.
    pub fn discard_uncommitted_delivery_commit(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(session_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {session_id} not found"),
            )
        })?;
        let prev_commits = record.delivery_commits.clone();
        let prev_outcomes = record.submission_outcomes.clone();
        let prev_status = record.status.clone();
        record
            .delivery_commits
            .retain(|c| c.submission_id != submission_id);
        record.submission_outcomes.remove(submission_id);
        if matches!(
            record.status,
            TurnState::Completed | TurnState::Error { .. }
        ) {
            record.status = TurnState::Idle;
        }
        if let Err(error) = self.persist_session_locked(&inner, session_id) {
            if let Some(record) = inner.index.get_mut(session_id) {
                record.delivery_commits = prev_commits;
                record.submission_outcomes = prev_outcomes;
                record.status = prev_status;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }
    #[must_use]
    pub fn current_task_version(&self, session_id: &str) -> Option<u32> {
        self.with_session(session_id, |rec| {
            let v = rec.current_task_version();
            (v > 0).then_some(v)
        })
        .flatten()
    }

    /// Atomically persist a durable `CorrectionRecord` BEFORE cancelling prior
    /// queued/running Worker attempts so crashes between cancel and enqueue
    /// deterministically recover the revised instruction and target version.
    pub fn register_work_correction(
        &self,
        worker_id: &str,
        correction_id: &str,
        brief: &str,
        origin_message_id: Option<String>,
        fingerprint: &str,
        now_ms: u64,
    ) -> std::io::Result<u32> {
        self.register_correction_with_contract(
            worker_id,
            crate::CorrectionRecord {
                correction_id: correction_id.to_owned(),
                brief: brief.to_owned(),
                origin_message_id,
                fingerprint: fingerprint.to_owned(),
                created_at_ms: now_ms,
                ..Default::default()
            },
        )
    }

    /// Persist the new contract and the associated write scope in the same
    /// session update. A crash must never pair a new version with old targets.
    pub fn register_correction_with_contract(
        &self,
        worker_id: &str,
        mut correction: crate::CorrectionRecord,
    ) -> std::io::Result<u32> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev_ledger = record.revision_ledger.clone();
        let prev_active = record.active_task_version;
        let prev_contract = record.work_contract.clone();
        let prev_updated = record.updated_at;
        let target_version =
            record.current_task_version().max(1).saturating_add(1);
        for entry in &mut record.revision_ledger {
            if matches!(
                entry.status,
                crate::CorrectionStatus::Registered
                    | crate::CorrectionStatus::ReceiptEnqueued
            ) {
                entry.status = crate::CorrectionStatus::Superseded;
                entry.pending_contract = None;
            }
        }
        correction.target_version = target_version;
        correction.status = crate::CorrectionStatus::Registered;
        correction.receipt_id = None;
        let now_ms = correction.created_at_ms;
        if let Some(ref mut contract) = correction.pending_contract {
            contract.revision = target_version;
        } else if let Some(ref mut wc) = record.work_contract {
            wc.revision = target_version;
        }
        record.revision_ledger.push(correction);
        record.active_task_version = Some(target_version);
        record.updated_at = now_ms;
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.revision_ledger = prev_ledger;
                record.active_task_version = prev_active;
                record.work_contract = prev_contract;
                record.updated_at = prev_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(target_version)
    }

    /// Link a registered correction record to its queued strict receipt (or mark
    /// stale entries superseded cleanly on boot recovery).
    pub fn mark_work_correction_enqueued(
        &self,
        worker_id: &str,
        correction_id: &str,
        receipt_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(worker_id) else {
            return Ok(());
        };
        let prev_ledger = record.revision_ledger.clone();
        let mut changed = false;
        let target_ver = record.current_task_version();
        let prev_contract = record.work_contract.clone();
        for entry in &mut record.revision_ledger {
            if entry.correction_id == correction_id
                && entry.target_version == target_ver
                && entry.status == crate::CorrectionStatus::Registered
            {
                entry.status = crate::CorrectionStatus::ReceiptEnqueued;
                entry.receipt_id = Some(receipt_id.to_owned());
                if let Some(contract) = entry.pending_contract.take() {
                    record.work_contract = Some(contract);
                }
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        for entry in &mut record.revision_ledger {
            if entry.correction_id != correction_id
                && entry.target_version < target_ver
                && matches!(
                    entry.status,
                    crate::CorrectionStatus::Registered
                        | crate::CorrectionStatus::ReceiptEnqueued
                )
            {
                entry.status = crate::CorrectionStatus::Superseded;
            }
        }
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.revision_ledger = prev_ledger;
                record.work_contract = prev_contract;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Marks an un-enqueued `Registered` correction record as `Superseded` when
    /// `revise_work` fails closed (e.g. `WORK_QUEUE_FULL`) so startup recovery
    /// never resurrects a rejected revision.
    pub fn cancel_work_correction(
        &self,
        worker_id: &str,
        correction_id: &str,
    ) -> std::io::Result<()> {
        self.supersede_correction(worker_id, Some(correction_id))
            .map(|_| ())
    }

    /// An explicit Stop also owns the interval before a receipt exists.
    pub fn stop_pending_correction(
        &self,
        worker_id: &str,
    ) -> std::io::Result<bool> {
        self.supersede_correction(worker_id, None)
    }

    fn supersede_correction(
        &self,
        worker_id: &str,
        correction_id: Option<&str>,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(worker_id) else {
            return Ok(false);
        };
        let prev_ledger = record.revision_ledger.clone();
        let mut changed = false;
        for entry in &mut record.revision_ledger {
            if correction_id.is_none_or(|id| entry.correction_id == id)
                && entry.status == crate::CorrectionStatus::Registered
                && entry.receipt_id.is_none()
            {
                entry.status = crate::CorrectionStatus::Superseded;
                entry.cancelled_by_user = correction_id.is_none();
                entry.pending_contract = None;
                entry.write_paths = Some(Vec::new());
                entry.delivery_paths.clear();
                changed = true;
            }
        }
        if !changed {
            return Ok(false);
        }
        if let Err(error) = self.persist_session_locked(&inner, worker_id) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.revision_ledger = prev_ledger;
            }
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Record a resolved target lock on a Router session (`card_id` / `origin_message_id`).
    pub fn record_resolved_target_lock(
        &self,
        id: &str,
        key: String,
        target_lock: ScopedFileEditLock,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.resolved_target_locks.clone();
        record.resolved_target_locks.insert(key, target_lock);
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.resolved_target_locks = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }
}

pub(super) fn origin_message_id_in_record(
    record: &SessionRecord,
    submission_id: &str,
) -> Option<String> {
    if let Some(origin) = record
        .submission_attributions
        .get(submission_id)
        .and_then(|attr| attr.origin_message_id.clone())
    {
        return Some(origin);
    }
    record
        .messages
        .iter()
        .find(|msg| {
            msg.id == submission_id
                && msg.role == Role::User
                && msg.source == MessageSource::User
        })
        .map(|msg| msg.id.clone())
}
