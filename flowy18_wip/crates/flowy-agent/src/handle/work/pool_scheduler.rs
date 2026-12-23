//! Worker revision scheduling, workspace re-validation, and strict receipt enqueue.

use std::sync::Arc;

use flowy_agent_core::{
    CorrectionStatus, DispatchOrigin, DispatchRecord, PromptSubmission,
    SubmissionAttribution,
};

use super::revision_reconcile::latest_session_submission_id;
use crate::handle::router::{
    DispatchWorkResult, dispatch_fingerprint, verify_child_ownership,
};
use crate::handle::{
    AcceptanceQueue, AgentRuntime, AgentUpdate, Ordering, ReceiptState,
    TurnState, TurnStatus, lock, now_ms, persist_index,
};

fn revision_replay(
    worker: &flowy_agent_core::SessionRecord,
    mut result: DispatchWorkResult,
) -> DispatchWorkResult {
    if worker.revision_ledger.iter().any(|entry| {
        entry.receipt_id.as_ref() == Some(&result.receipt_id)
            && entry.target_version != worker.current_task_version()
    }) {
        "superseded".clone_into(&mut result.status);
    }
    result
}

impl AgentRuntime {
    fn latest_worker_receipt(
        &self,
        worker_id: &str,
    ) -> Option<flowy_agent_core::AcceptedMessage> {
        AcceptanceQueue::new(self.state.root.clone())
            .all()
            .ok()?
            .into_iter()
            .rev()
            .find(|receipt| {
                !receipt.cancelled
                    && receipt
                        .target_session_id
                        .as_deref()
                        .or(receipt.session_hint.as_deref())
                        == Some(worker_id)
            })
    }

    pub(super) fn latest_worker_submission(
        &self,
        worker_id: &str,
    ) -> Option<PromptSubmission> {
        self.latest_worker_receipt(worker_id)
            .and_then(|receipt| receipt.submission)
    }

    pub(in crate::handle) fn revise_work(
        self: &Arc<Self>,
        root_session_id: &str,
        worker_id: &str,
        revision_brief: &str,
        request_id: Option<&str>,
    ) -> Result<DispatchWorkResult, &'static str> {
        if self.state.shutdown_requested.load(Ordering::Acquire) {
            return Err("HOST_SHUTTING_DOWN");
        }
        self.state.work_pool.ensure_execution_authority()?;
        let brief = revision_brief.trim();
        let req_id = request_id.map(str::trim).filter(|s| !s.is_empty());
        let dispatch_identity = req_id.map(|r| format!("req:{r}"));
        if brief.is_empty() {
            return Err("INVALID_ARGS");
        }
        let fingerprint =
            dispatch_fingerprint("revise", Some(worker_id), None, brief, &[]);
        let now = now_ms();
        let corr_id = req_id.map_or_else(
            || format!("corr-{now}-{}", crate::handle::next_stamp()),
            str::to_owned,
        );
        let (
            engine,
            worker_mode,
            reap_wait,
            target_version,
            origin_message_id,
            latest_receipt_is_plain,
            prior_worker_submission,
            dependency,
        ) = {
            let _dispatch = lock(&self.state.dispatch);
            let engine =
                lock(&self.engine).clone().ok_or("notice.agent_failed")?;
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            self.ensure_session_route_allowed(root_session_id)?;
            // Fail closed on missing/unsafe bound workspace directories BEFORE
            // registering a correction or destructively cancelling the active worker.
            self.validate_session_workspace_by_record(worker_id, &worker)?;
            if let Some(parent) = engine.session(root_session_id) {
                self.validate_session_workspace_by_record(
                    root_session_id,
                    &parent,
                )?;
            }
            if let Some(dedup) = self.lookup_idempotent_dispatch(
                &engine,
                root_session_id,
                req_id,
                dispatch_identity.as_deref(),
                &fingerprint,
                Some(worker.access_mode),
            )? {
                return Ok(revision_replay(&worker, dedup));
            }
            if let Some(req_id) = req_id
                && let Some(existing) = worker
                    .revision_ledger
                    .iter()
                    .rev()
                    .find(|c| c.correction_id == req_id)
            {
                if existing.fingerprint != fingerprint {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                if existing.cancelled_by_user {
                    return Err("notice.target_card_resolved_hint");
                }
                if existing.status == CorrectionStatus::Registered {
                    return Err("notice.agent_busy");
                }
                if let Some(ref rid) = existing.receipt_id {
                    let status = self
                        .child_works(root_session_id)
                        .into_iter()
                        .find(|w| w.work_id == worker_id)
                        .map_or_else(
                            || {
                                crate::handle::router::ChildWorkState::Queued
                                    .as_str()
                                    .to_owned()
                            },
                            |w| w.state.as_str().to_owned(),
                        );
                    return Ok(revision_replay(
                        &worker,
                        DispatchWorkResult {
                            work_id: worker_id.to_owned(),
                            receipt_id: rid.clone(),
                            status,
                            access_mode: worker.access_mode,
                            deduplicated: true,
                        },
                    ));
                }
            }
            crate::handle::queue::ensure_work_effects_settled(
                &self.state.root,
                worker_id,
            )?;
            let origin_message_id = latest_session_submission_id(&worker)
                .and_then(|sub| {
                    worker
                        .submission_attributions
                        .get(&sub)
                        .and_then(|a| a.origin_message_id.clone())
                })
                .or_else(|| {
                    worker
                        .receipt_attributions
                        .values()
                        .rfind(|a| a.origin_message_id.is_some())
                        .and_then(|a| a.origin_message_id.clone())
                })
                .or_else(|| {
                    worker
                        .revision_ledger
                        .iter()
                        .rev()
                        .find_map(|c| c.origin_message_id.clone())
                });
            // Pre-check bounded SQLite queue capacity BEFORE persisting a
            // `CorrectionRecord` or cancelling an actively running Worker. If
            // `worker_id` currently owns a `Queued` SQLite item, cancelling its
            // prior receipt will free a queue slot; otherwise fail closed now
            // without harming the live Worker or writing a dangling correction.
            let receipts = AcceptanceQueue::new(self.state.root.clone())
                .all()
                .map_err(|_| "notice.session_storage_failed")?;
            let mut owned = receipts.iter().rev().filter(|receipt| {
                receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                    == Some(worker_id)
            });
            // Planned work must go through replace_router_assignment. An
            // ordinary correction would bypass its exact grant and start gate.
            if owned
                .clone()
                .next()
                .is_some_and(flowy_agent_core::AcceptedMessage::is_assignment)
                || owned
                    .clone()
                    .any(|r| r.is_assignment() && !r.assignment_acknowledged)
            {
                return Err("ASSIGNMENT_CONFLICT");
            }
            let worker_frees_queued_slot = owned.clone().any(|r| {
                r.completed_at_ms.is_none()
                    && !r.dead
                    && !r.cancelled
                    && self.state.work_pool.is_task_queued(&r.id)
            });
            if !worker_frees_queued_slot
                && let Err(err) = self.state.work_pool.ensure_queue_capacity()
            {
                return Err(
                    if let flowy_agent_store::StoreError::QueueFull { .. } = err
                    {
                        "WORK_QUEUE_FULL"
                    } else {
                        self.state.report_storage_error();
                        "notice.session_storage_failed"
                    },
                );
            }
            // Queued originals may never have installed a session contract.
            // A stopped receipt retains its declared files, not its grants.
            let latest_targets = owned.clone().next();
            let latest_receipt = owned.find(|r| !r.cancelled).cloned();
            let mut correction = flowy_agent_core::CorrectionRecord {
                correction_id: corr_id.clone(),
                brief: brief.to_owned(),
                origin_message_id: origin_message_id.clone(),
                fingerprint: fingerprint.clone(),
                created_at_ms: now,
                ..Default::default()
            };
            correction.pending_contract = super::revision_targets::apply(
                &worker,
                latest_targets,
                &mut correction,
            );
            // No new version may be observed until the old attempt has lost
            // its final-replace permit. Registration failure cannot restore it.
            if let Some((_, fence)) =
                lock(&self.state.write_fences).get(worker_id)
            {
                fence.revoke();
            }
            // Persist `CorrectionRecord` BEFORE cancelling prior receipts or active
            // turns, closing the cancel-to-enqueue crash window deterministically.
            let target_version = engine
                .register_correction_with_contract(worker_id, correction)
                .map_err(|_| {
                    self.state.report_storage_error();
                    "notice.session_storage_failed"
                })?;
            lock(&self.state.worker_task_versions)
                .insert(worker_id.to_owned(), target_version);
            // A late approval must not resume the previous attempt while the
            // dispatch lock is released to reap it.
            self.state.approvals.clear_on_turn_boundary(
                worker_id,
                crate::handle::approval_gate::TurnBoundaryPolicy {
                    clear_denials: true,
                    preserve_pending_approvals: false,
                },
            );
            // Capture the worker's latest active receipt submission BEFORE
            // `cancel_receipts_for_sessions` marks it cancelled so cold-restart
            // revisions preserve active turn scope while plain continuations
            // never resurrect an earlier turn's attachments or skills.
            let dependency = latest_receipt.as_ref().map_or_else(
                || worker.dependency.clone(),
                |receipt| super::effective_receipt_dependency(&engine, receipt),
            );
            let latest_receipt_is_plain = latest_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.submission.is_none());
            let prior_worker_submission = latest_receipt.and_then(|receipt| {
                let origin_matches = match (
                    origin_message_id.as_deref(),
                    receipt.origin_message_id.as_deref(),
                ) {
                    (Some(expected), Some(actual)) => expected == actual,
                    _ => true,
                };
                origin_matches.then_some(receipt.submission).flatten()
            });
            let _cancelled_prior =
                crate::handle::observer::cancel_receipts_for_sessions(
                    &self.state,
                    std::iter::once(worker_id),
                );
            let (_cancel_outcome, reap_wait) =
                self.cancel_session_locked(worker_id)?;
            if !worker.pending_cards.is_empty()
                || worker.status == TurnState::WaitingForUser
            {
                engine
                    .clear_pending_cards(worker_id, TurnState::Stopped)
                    .map_err(|_| "notice.session_storage_failed")?;
                if let Some(live) = lock(&self.state.live).get_mut(worker_id) {
                    live.status = TurnStatus::Stopped;
                    live.updated_at = now_ms();
                }
            }
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            (
                engine,
                worker.access_mode,
                reap_wait,
                target_version,
                origin_message_id,
                latest_receipt_is_plain,
                prior_worker_submission,
                dependency,
            )
        };

        // Allow fast async aborts to unwind briefly outside `_dispatch` without
        // blocking or aborting when an active step takes longer to reap (strict
        // `expected_task_version` receipts cleanly await idle claim in queue).
        self.await_fast_cancel_settle(reap_wait);
        #[cfg(test)]
        {
            let hook = lock(&self.state.before_revise_enqueue_hook).clone();
            if let Some(hook) = hook {
                hook(worker_id, &corr_id)?;
            }
        }

        let dispatched = {
            let _dispatch = lock(&self.state.dispatch);
            if self.state.shutdown_requested.load(Ordering::Acquire) {
                return Err("HOST_SHUTTING_DOWN");
            }
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            // Re-validate bound workspace directories after cancel-settle
            // before enqueuing the revised receipt (closes TOCTOU window).
            self.validate_session_workspace_by_record(worker_id, &worker)?;
            if let Some(parent) = engine.session(root_session_id) {
                self.validate_session_workspace_by_record(
                    root_session_id,
                    &parent,
                )?;
            }
            if let Some(dedup) = self.lookup_idempotent_dispatch(
                &engine,
                root_session_id,
                req_id,
                dispatch_identity.as_deref(),
                &fingerprint,
                Some(worker.access_mode),
            )? {
                return Ok(revision_replay(&worker, dedup));
            }
            if worker.current_task_version() != target_version
                || !worker.revision_ledger.last().is_some_and(|entry| {
                    entry.correction_id == corr_id
                        && entry.target_version == target_version
                        && entry.status == CorrectionStatus::Registered
                })
            {
                // The newer correction owns its receipt. This superseded
                // request was never accepted and must not clear a newer draft.
                return Err("notice.agent_busy");
            }
            crate::handle::queue::ensure_work_effects_settled(
                &self.state.root,
                worker_id,
            )?;
            if !worker.pending_cards.is_empty()
                || worker.status == TurnState::WaitingForUser
            {
                let _ = engine.clear_pending_cards(worker_id, TurnState::Idle);
                if let Some(live) = lock(&self.state.live).get_mut(worker_id) {
                    live.status = TurnStatus::Idle;
                    live.updated_at = now_ms();
                }
                let _ = persist_index(&self.state);
            }
            let now = now_ms();
            if let Err(err) = self.state.work_pool.ensure_queue_capacity() {
                let _ = engine.cancel_work_correction(worker_id, &corr_id);
                return Err(
                    if let flowy_agent_store::StoreError::QueueFull { .. } = err
                    {
                        "WORK_QUEUE_FULL"
                    } else {
                        self.state.report_storage_error();
                        "notice.session_storage_failed"
                    },
                );
            }
            let queue = AcceptanceQueue::new(self.state.root.clone());
            let dispatch_origin = DispatchOrigin {
                router_session_id: Some(root_session_id.to_owned()),
                origin_message_id: origin_message_id.clone(),
                dispatch_identity: dispatch_identity.clone(),
                dispatch_fingerprint: Some(fingerprint.clone()),
                expected_task_version: Some(target_version),
                expected_deliverables: worker
                    .revision_ledger
                    .last()
                    .and_then(|entry| entry.pending_contract.as_ref())
                    .or(worker.work_contract.as_ref())
                    .map_or_default(|contract| contract.required_items.clone()),
                expected_write_paths: worker
                    .revision_ledger
                    .last()
                    .and_then(|entry| entry.write_paths.clone())
                    .unwrap_or_default(),
                dependency,
            };
            let inherited_submission = if latest_receipt_is_plain {
                None
            } else {
                origin_message_id
                    .as_deref()
                    .map(|oid| {
                        self.router_turn_submission_with_fallback(
                            root_session_id,
                            oid,
                        )
                    })
                    .filter(|ctx| !ctx.is_empty())
                    .map(|ctx| PromptSubmission {
                        text: brief.to_owned(),
                        display_text: None,
                        skills: ctx.inherited_skills,
                        references: ctx.context_references,
                        attachments: ctx.authorized_attachments,
                        quote: None,
                    })
                    .or_else(|| {
                        prior_worker_submission.map(|mut sub| {
                            brief.clone_into(&mut sub.text);
                            sub.display_text = None;
                            sub
                        })
                    })
            };
            let receipt = match inherited_submission {
                Some(structured) => queue.accept_strict_with_submission(
                    worker_id,
                    structured,
                    req_id,
                    dispatch_origin,
                    now,
                ),
                None => queue.accept_strict_with_origin(
                    worker_id,
                    brief,
                    req_id,
                    dispatch_origin,
                    now,
                ),
            }
            .map_err(|_| {
                let _ = engine.cancel_work_correction(worker_id, &corr_id);
                self.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
            let payload_json = serde_json::json!({
                "kind": "revise_work",
                "router_id": root_session_id,
                "worker_id": worker_id,
            })
            .to_string();
            if let Err(err) = self.state.work_pool.enqueue_task(
                &receipt.id,
                worker_id,
                worker.workspace.as_ref().map(|ws| ws.root.as_path()),
                payload_json,
            ) {
                let _ = queue.cancel(&receipt.id, now_ms());
                let _ = engine.cancel_work_correction(worker_id, &corr_id);
                return Err(
                    if let flowy_agent_store::StoreError::QueueFull { .. } = err
                    {
                        "WORK_QUEUE_FULL"
                    } else {
                        self.state.report_storage_error();
                        "notice.session_storage_failed"
                    },
                );
            }
            if engine
                .mark_work_correction_enqueued(worker_id, &corr_id, &receipt.id)
                .is_err()
            {
                // The journal may have accepted a receipt, but its candidate
                // contract is not active. Retire it before releasing dispatch.
                // Boot also checks the cancellation if the session log remains
                // unavailable here.
                if matches!(queue.cancel(&receipt.id, now_ms()), Ok(true)) {
                    self.state.work_pool.settle_task_status(
                        &receipt.id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                    let _ = engine.cancel_work_correction(worker_id, &corr_id);
                }
                self.state.report_storage_error();
                return Err("work_stage.revision_unknown");
            }
            if let Some(explicit_id) = req_id
                && engine
                    .record_dispatch_request(
                        root_session_id,
                        DispatchRecord {
                            request_id: explicit_id.to_owned(),
                            fingerprint,
                            worker_id: worker_id.to_owned(),
                            receipt_id: receipt.id.clone(),
                            origin_message_id: origin_message_id.clone(),
                            dispatch_identity: dispatch_identity.clone(),
                            created_at_ms: now,
                        },
                    )
                    .is_err()
            {
                // This bounded Router index is reconstructed from the durable
                // receipt on replay and boot. Do not undo an activated contract
                // because the redundant lookup cache could not be persisted.
                self.state.report_storage_error();
            }
            let _ = engine.record_worker_receipt_attribution(
                worker_id,
                &receipt.id,
                SubmissionAttribution {
                    router_session_id: Some(root_session_id.to_owned()),
                    origin_message_id,
                    dispatch_identity,
                    receipt_id: Some(receipt.id.clone()),
                    attempt_id: None,
                },
            );
            self.state.push_update(AgentUpdate::Receipt {
                id: receipt.id.clone(),
                state: ReceiptState::Queued,
            });
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            DispatchWorkResult {
                work_id: worker_id.to_owned(),
                receipt_id: receipt.id,
                status: "queued".to_owned(),
                access_mode: worker_mode,
                deduplicated: false,
            }
        };
        if self.state.autonomous_drain.load(Ordering::Acquire) {
            self.kick_autonomous_drain();
        }
        Ok(dispatched)
    }
}
