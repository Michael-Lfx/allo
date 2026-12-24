//! Attempt settlement, retry safety classification, and unsettled external-effect guards.

use std::path::Path;

use super::retry_backoff::{
    release_backoff, release_backoff_for_state, retry_class_label,
};
use crate::handle::{
    ACCEPTED_MAX_ATTEMPTS, AcceptanceQueue, AcceptedMessage, AgentRuntime,
    AgentUpdate, HostState, ReceiptState, TurnStatus, lock, now_ms,
};

pub(in crate::handle) fn ensure_work_effects_settled(
    root: &Path,
    session_id: &str,
) -> Result<(), &'static str> {
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipts = queue
        .active()
        .map_err(|_| "notice.session_storage_failed")?;
    if receipts
        .iter()
        .any(|r| unsettled_effect_owner(r) == Some(session_id))
    {
        return Err("notice.retry_needs_verification");
    }
    Ok(())
}

pub(super) fn unsettled_effect_owner(
    receipt: &AcceptedMessage,
) -> Option<&str> {
    if receipt.dead
        && receipt.needs_verification
        && receipt.completed_at_ms.is_none()
        && !receipt.cancelled
    {
        receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
    } else {
        None
    }
}

/// Settlement summary returned by [`AgentRuntime::finish_accepted_if_owned`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::handle) struct FinishAcceptedOutcome {
    pub(in crate::handle) gave_up: bool,
    pub(in crate::handle) sqlite_settled: bool,
    pub(in crate::handle) pool_status:
        Option<flowy_agent_store::WorkQueueStatus>,
}

impl AgentRuntime {
    pub(in crate::handle) fn finish_accepted(
        &self,
        completed: bool,
    ) -> Result<bool, &'static str> {
        let (outcome, settled_receipt_id) =
            self.finish_accepted_locked(None, None, completed, None, None)?;
        if let Some(receipt_id) = settled_receipt_id
            .as_deref()
            .filter(|id| id.starts_with("assignment-accepted-"))
        {
            let engine = lock(&self.engine)
                .clone()
                .ok_or("notice.session_storage_failed")?;
            super::settle_finished_assignment(
                &self.state,
                &engine,
                receipt_id,
            )?;
        }
        Ok(outcome.gave_up)
    }

    pub(in crate::handle) fn has_owned_claim(
        &self,
        session_id: &str,
        submission_id: Option<&str>,
    ) -> bool {
        submission_id.is_some_and(|sub| {
            lock(&self.state.active_claims).values().any(|claim| {
                claim.session_id == session_id && claim.submission_id == sub
            })
        })
    }

    pub(in crate::handle) fn finish_accepted_if_owned(
        &self,
        session_id: &str,
        submission_id: Option<&str>,
        completed: bool,
        error_hint: Option<&str>,
        pool_status_override: Option<flowy_agent_store::WorkQueueStatus>,
    ) -> Result<FinishAcceptedOutcome, &'static str> {
        if !self.has_owned_claim(session_id, submission_id) {
            return Ok(FinishAcceptedOutcome::default());
        }
        self.finish_accepted_locked(
            Some(session_id),
            submission_id,
            completed,
            error_hint,
            pool_status_override,
        )
        .map(|(outcome, _)| outcome)
    }

    fn finish_accepted_locked(
        &self,
        expected_session: Option<&str>,
        expected_submission: Option<&str>,
        completed: bool,
        error_hint: Option<&str>,
        pool_status_override: Option<flowy_agent_store::WorkQueueStatus>,
    ) -> Result<(FinishAcceptedOutcome, Option<String>), &'static str> {
        let _drain = lock(&self.state.accept_drain);
        let _dispatch = lock(&self.state.dispatch);
        let claim = if let Some(session_id) = expected_session {
            let Some(submission_id) = expected_submission else {
                return Ok((FinishAcceptedOutcome::default(), None));
            };
            lock(&self.state.active_claims)
                .values()
                .find(|claim| {
                    claim.session_id == session_id
                        && claim.submission_id == submission_id
                })
                .cloned()
        } else {
            self.primary_claim()
        };
        let Some(claim) = claim else {
            return Ok((FinishAcceptedOutcome::default(), None));
        };
        let queue = AcceptanceQueue::new(self.state.root.clone());
        let now = now_ms();
        let receipt_on_disk = queue
            .get(&claim.receipt_id)
            .map_err(|_| "notice.session_storage_failed")?;
        let pending_effects = receipt_on_disk
            .as_ref()
            .map_or(&[][..], |r| r.pending_effects.as_slice());
        let engine = lock(&self.engine).clone();
        let (engine_error, delivery_target) = engine
            .as_ref()
            .and_then(|eng| eng.session(&claim.session_id))
            .map_or((None, None), |rec| {
                let err = match &rec.status {
                    flowy_agent_core::TurnState::Error { message } => {
                        Some(message.clone())
                    }
                    _ => None,
                };
                let has_deliv = rec
                    .delivery_commits
                    .iter()
                    .any(|commit| commit.submission_id == claim.submission_id);
                let deliv = has_deliv.then(|| {
                    (
                        claim.session_id.clone(),
                        Some(claim.submission_id.clone()),
                    )
                });
                (err, deliv)
            });
        let live_error = lock(&self.state.live)
            .get(&claim.session_id)
            .and_then(|live| match &live.status {
                TurnStatus::Error { message } => Some(message.clone()),
                _ => None,
            });
        let effective_error = error_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(engine_error)
            .or(live_error)
            .or_else(|| {
                receipt_on_disk.as_ref().and_then(|r| r.last_error.clone())
            });
        let verifier = lock(&self.state.external_effect_verifier).clone();
        let dependency_superseded = !completed
            && effective_error
                .as_deref()
                .is_some_and(|err| err.starts_with("DEPENDENCY_SUPERSEDED"));
        let deterministic_failure = !completed
            && effective_error.as_deref().is_some_and(|err| {
                flowy_agent_core::classify_failure(err)
                    == flowy_agent_core::FailureClass::Deterministic
            });
        let retained_effects;
        let evaluated_effects =
            if dependency_superseded || deterministic_failure {
                retained_effects = pending_effects
                    .iter()
                    .filter(|effect| !effect.isolated_staging)
                    .cloned()
                    .collect::<Vec<_>>();
                retained_effects.as_slice()
            } else {
                pending_effects
            };
        // A durable artifact is not proof that all other effects passed the
        // host gate. Never replay a rejected turn or mark it safely delivered.
        let gate_rejected = !completed
            && error_hint
                == Some(crate::handle::submit::DELIVERY_GATE_REJECTED);
        let decision = if gate_rejected {
            flowy_agent_core::RetrySafetyDecision::DeterministicBlocked {
                reason: crate::handle::submit::DELIVERY_GATE_REJECTED
                    .to_owned(),
            }
        } else if completed {
            flowy_agent_core::RetrySafetyDecision::SafeRetry
        } else {
            flowy_agent_core::evaluate_retry_safety(
                effective_error.as_deref(),
                if dependency_superseded {
                    None
                } else {
                    delivery_target
                },
                evaluated_effects,
                verifier.as_ref(),
            )
        };
        let rebind_dependency = dependency_superseded
            && matches!(
                decision,
                flowy_agent_core::RetrySafetyDecision::SafeRetry
            );
        let (settled_completed, gave_up, block_note, verified_settled) =
            if rebind_dependency {
                let exhausted =
                    claim.attempts >= ACCEPTED_MAX_ATTEMPTS.saturating_add(4);
                let note =
                    exhausted.then(|| flowy_agent_core::RetryBlockNote {
                        failure_class:
                            flowy_agent_core::FailureClass::Deterministic,
                        needs_verification: false,
                        error: effective_error.clone().unwrap_or_default(),
                    });
                (false, exhausted, note, false)
            } else if completed {
                (true, false, None, false)
            } else {
                match &decision {
                    flowy_agent_core::RetrySafetyDecision::UseDeliveryRetry {
                        ..
                    } => (true, false, None, false),
                    flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
                        summary,
                    } if dependency_superseded => (
                        false,
                        true,
                        Some(flowy_agent_core::RetryBlockNote {
                            failure_class: flowy_agent_core::FailureClass::Transient,
                            needs_verification: true,
                            error: summary.clone().unwrap_or_else(|| {
                                "dependency changed after an action was applied".into()
                            }),
                        }),
                        false,
                    ),
                    flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
                        ..
                    } => (true, false, None, true),
                    flowy_agent_core::RetrySafetyDecision::NeedsVerification {
                        reason,
                        ..
                    } => (
                        false,
                        true,
                        Some(flowy_agent_core::RetryBlockNote {
                            failure_class: flowy_agent_core::FailureClass::Transient,
                            needs_verification: true,
                            error: reason.clone(),
                        }),
                        false,
                    ),
                    flowy_agent_core::RetrySafetyDecision::DeterministicBlocked {
                        reason,
                    } => (
                        false,
                        true,
                        Some(flowy_agent_core::RetryBlockNote {
                            failure_class: flowy_agent_core::FailureClass::Deterministic,
                            needs_verification: gate_rejected,
                            error: reason.clone(),
                        }),
                        false,
                    ),
                    flowy_agent_core::RetrySafetyDecision::SafeRetry => {
                        let exhausted =
                            claim.attempts >= ACCEPTED_MAX_ATTEMPTS;
                        let note = exhausted.then(|| {
                            flowy_agent_core::RetryBlockNote {
                                failure_class: flowy_agent_core::FailureClass::Transient,
                                needs_verification: false,
                                error: effective_error
                                    .clone()
                                    .unwrap_or_default(),
                            }
                        });
                        (false, exhausted, note, false)
                    }
                }
            };
        let outcome = if settled_completed {
            "completed"
        } else if gave_up {
            "gave_up"
        } else {
            "released"
        };
        let removed_claim = {
            let mut claims = lock(&self.state.active_claims);
            if claims
                .get(&claim.receipt_id)
                .is_some_and(|current| current.attempt_id == claim.attempt_id)
            {
                claims.remove(&claim.receipt_id)
            } else {
                None
            }
        };
        let backoff_ms = if settled_completed || gave_up || rebind_dependency {
            0
        } else {
            release_backoff_for_state(&self.state, claim.attempts)
        };
        let retry_class = if completed {
            "not_applicable"
        } else {
            retry_class_label(&decision)
        };
        let result = if settled_completed {
            queue.complete(&claim.receipt_id, &claim.attempt_id, now)
        } else if let Some(note) = block_note {
            queue.give_up_with_note(
                &claim.receipt_id,
                &claim.attempt_id,
                note,
                now,
            )
        } else if gave_up {
            queue.give_up(&claim.receipt_id, &claim.attempt_id, now)
        } else {
            queue.release(&claim.receipt_id, &claim.attempt_id, now, backoff_ms)
        };
        let mut requested_status = None;
        if let Ok(applied) = result {
            claim.heartbeat_cancel.cancel();
            if applied {
                let (default_pool_status, next_state) = if settled_completed {
                    (
                        flowy_agent_store::WorkQueueStatus::Completed,
                        ReceiptState::Completed,
                    )
                } else if gave_up {
                    (
                        flowy_agent_store::WorkQueueStatus::Failed,
                        ReceiptState::Dead,
                    )
                } else {
                    (
                        flowy_agent_store::WorkQueueStatus::Queued,
                        ReceiptState::Retrying,
                    )
                };
                // A released retry keeps the unified Work row queued for its
                // next attempt; terminal pool overrides apply only once the
                // receipt itself reaches a terminal state.
                let pool_status = if settled_completed || gave_up {
                    lock(&self.state.unstarted_storage_rollbacks)
                        .remove(&claim.receipt_id);
                    pool_status_override.unwrap_or(default_pool_status)
                } else {
                    default_pool_status
                };
                if verified_settled {
                    if let Some(eng) = &engine {
                        let _ = eng.clear_pending_cards(
                            &claim.session_id,
                            flowy_agent_core::TurnState::Idle,
                        );
                        let _ = eng.set_submission_outcome(
                            &claim.session_id,
                            &claim.submission_id,
                            flowy_agent_core::SubmissionOutcome::Completed,
                        );
                    }
                    if let Some(live) =
                        lock(&self.state.live).get_mut(&claim.session_id)
                    {
                        live.status = TurnStatus::Completed;
                        live.turn_started_at = None;
                        live.updated_at = now;
                    }
                    self.state.push_update(AgentUpdate::Session {
                        id: claim.session_id.clone(),
                    });
                }
                requested_status = Some(pool_status);
                self.state.push_update(AgentUpdate::Receipt {
                    id: claim.receipt_id.clone(),
                    state: next_state,
                });
                if gave_up && !pending_effects.is_empty() {
                    self.state.push_update(AgentUpdate::Session {
                        id: claim.session_id.clone(),
                    });
                }
                let root_session_id =
                    self.root_session_id_for(&claim.session_id);
                tracing::info!(
                    target: "flowy.acceptance",
                    event = outcome,
                    receipt_id = %claim.receipt_id,
                    attempt_id = %claim.attempt_id,
                    attempts = claim.attempts,
                    session_id = %claim.session_id,
                    root_session_id = %root_session_id,
                    "settled accepted receipt"
                );
                tracing::info!(
                    target: "flowy.timeline",
                    event = "attempt_settled",
                    receipt_id = %claim.receipt_id,
                    attempt_id = %claim.attempt_id,
                    work_id = %claim.session_id,
                    submission_id = %claim.submission_id,
                    origin_message_id = claim.attribution.origin_message_id.as_deref().unwrap_or(""),
                    root_session_id = %root_session_id,
                    outcome,
                    retry_class,
                    backoff_ms,
                    attempts = claim.attempts,
                    verified_settled,
                    "settled attempt and determined retry policy"
                );
            }
            Ok((
                FinishAcceptedOutcome {
                    gave_up: applied && gave_up,
                    sqlite_settled: applied,
                    pool_status: requested_status,
                },
                applied.then_some(claim.receipt_id),
            ))
        } else {
            if let Some(restored) = removed_claim {
                lock(&self.state.active_claims)
                    .insert(restored.receipt_id.clone(), restored);
            }
            Err("notice.session_storage_failed")
        }
    }
}

pub(super) fn settle_and_notify_failed_attempt(
    state: &HostState,
    queue: &AcceptanceQueue,
    receipt_id: &str,
    attempt_id: &str,
    attempts: u32,
) {
    settle_and_notify_failed_attempt_with_error(
        state, queue, receipt_id, attempt_id, attempts, None,
    );
}

pub(super) fn settle_and_notify_failed_attempt_with_error(
    state: &HostState,
    queue: &AcceptanceQueue,
    receipt_id: &str,
    attempt_id: &str,
    attempts: u32,
    error: Option<&str>,
) {
    let deterministic = error.is_some_and(|err| {
        flowy_agent_core::classify_failure(err)
            == flowy_agent_core::FailureClass::Deterministic
    });
    let next_state = if deterministic {
        queue
            .give_up_with_note(
                receipt_id,
                attempt_id,
                flowy_agent_core::RetryBlockNote {
                    failure_class:
                        flowy_agent_core::FailureClass::Deterministic,
                    needs_verification: false,
                    error: error.unwrap_or_default().to_owned(),
                },
                now_ms(),
            )
            .ok()
            .filter(|&ok| ok)
            .map(|_| ReceiptState::Dead)
    } else {
        settle_failed_attempt(queue, receipt_id, attempt_id, attempts, now_ms())
    };
    tracing::warn!(
        target: "flowy.timeline",
        event = "submit_failed_retry",
        receipt_id = %receipt_id,
        attempt_id = %attempt_id,
        attempts,
        retry_class = if deterministic { "deterministic" } else { "transient" },
        error = %error.map_or_default(|e| flowy_agent_core::log_preview(e, 120)),
        "claim submission failed before completion"
    );
    if let Some(next_state) = next_state {
        if next_state == ReceiptState::Dead {
            lock(&state.unstarted_storage_rollbacks).remove(receipt_id);
        }
        let pool_status = match next_state {
            ReceiptState::Dead => flowy_agent_store::WorkQueueStatus::Failed,
            ReceiptState::Retrying | ReceiptState::Queued => {
                flowy_agent_store::WorkQueueStatus::Queued
            }
            ReceiptState::Completed => {
                flowy_agent_store::WorkQueueStatus::Completed
            }
            ReceiptState::Cancelled => {
                flowy_agent_store::WorkQueueStatus::Cancelled
            }
            ReceiptState::Running | ReceiptState::Quarantined => {
                flowy_agent_store::WorkQueueStatus::Failed
            }
        };
        state.work_pool.settle_task_status(receipt_id, pool_status);
        state.push_update(AgentUpdate::Receipt {
            id: receipt_id.to_owned(),
            state: next_state,
        });
    }
}

fn settle_failed_attempt(
    queue: &AcceptanceQueue,
    receipt_id: &str,
    attempt_id: &str,
    attempts: u32,
    now: u64,
) -> Option<ReceiptState> {
    if attempts >= ACCEPTED_MAX_ATTEMPTS {
        queue
            .give_up(receipt_id, attempt_id, now)
            .ok()
            .filter(|&ok| ok)
            .map(|_| ReceiptState::Dead)
    } else {
        queue
            .release(receipt_id, attempt_id, now, release_backoff(attempts))
            .ok()
            .filter(|&ok| ok)
            .map(|_| ReceiptState::Retrying)
    }
}
