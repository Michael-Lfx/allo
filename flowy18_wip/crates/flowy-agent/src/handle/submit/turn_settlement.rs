//! Spawned post-turn settlement: `DeferredTerminalGuard`, artifact capture, terminal gate, claim/slot reconciliation, and router wakeups.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use flowy_agent_core::{
    AcceptanceQueue, Engine, LoopOutcome, PromptTurn, ReceiptState, RunError,
    SessionRole, TurnState, WorkAccessMode, types::CancelToken,
};

use crate::handle::observer::{self, capture_turn_artifacts};
use crate::handle::{
    AgentRuntime, AgentUpdate, ChatLine, HostState, TurnStatus, lock, now_ms,
    take_session_claims, work_events,
};

use super::mutated_paths::submission_invoked_mutating_file_tool;
use super::terminal_gate::{
    TerminalGateInput, TerminalGateVerdict, evaluate_terminal_gate,
};

pub(in crate::handle) struct TurnSettlementSpec {
    pub(in crate::handle) state: Arc<HostState>,
    pub(in crate::handle) weak_harness: Weak<AgentRuntime>,
    pub(in crate::handle) engine: Arc<Engine>,
    pub(in crate::handle) config: crate::LlmConfig,
    pub(in crate::handle) id: String,
    pub(in crate::handle) turn_generation: u64,
    pub(in crate::handle) submit_service_epoch: u64,
    pub(in crate::handle) turn_done_signal: Option<CancelToken>,
    pub(in crate::handle) prompt: PromptTurn,
    pub(in crate::handle) completed_submission: Option<u128>,
    pub(in crate::handle) pool_task_id: String,
    pub(in crate::handle) cwd: PathBuf,
    pub(in crate::handle) dependency_staging_output: Option<PathBuf>,
    pub(in crate::handle) staged_intents_for_turn:
        Option<crate::publish_tool::StagedIntentLog>,
    pub(in crate::handle) expected_write_paths_for_post: Vec<String>,
    pub(in crate::handle) session_role: SessionRole,
    pub(in crate::handle) core_access_mode: WorkAccessMode,
    pub(in crate::handle) origin_message_id_for_post: Option<String>,
    pub(in crate::handle) session_root_id: Option<String>,
    pub(in crate::handle) dep_ctx_for_post:
        Option<crate::handle::work::DependencyContext>,
    pub(in crate::handle) is_router_announcement: bool,
    pub(in crate::handle) workspace_lease:
        Option<crate::handle::workspace_lock::WorkspaceLease>,
    pub(in crate::handle) work_slot_lease:
        Option<crate::handle::work::WorkSlotLease>,
    pub(in crate::handle) direct_business_write:
        Option<flowy_agent_store::ScopedBusinessWrite>,
    pub(in crate::handle) title_signal: Option<CancelToken>,
    pub(in crate::handle) title_prompt: String,
}

pub(in crate::handle) fn spawn_turn_settlement<F>(
    runtime: &tokio::runtime::Handle,
    turn: F,
    spec: TurnSettlementSpec,
) where
    F: Future<Output = Result<LoopOutcome, RunError>> + Send + 'static,
{
    let TurnSettlementSpec {
        state,
        weak_harness,
        engine,
        config,
        id,
        turn_generation,
        submit_service_epoch,
        turn_done_signal,
        prompt,
        completed_submission,
        pool_task_id,
        cwd,
        dependency_staging_output,
        staged_intents_for_turn,
        expected_write_paths_for_post,
        session_role,
        core_access_mode,
        origin_message_id_for_post,
        session_root_id,
        dep_ctx_for_post,
        is_router_announcement,
        mut workspace_lease,
        mut work_slot_lease,
        mut direct_business_write,
        title_signal,
        title_prompt,
    } = spec;
    runtime.spawn(async move {
        struct DeferredTerminalGuard {
            state: Arc<crate::handle::HostState>,
            id: String,
            turn_generation: u64,
        }
        impl Drop for DeferredTerminalGuard {
            fn drop(&mut self) {
                self.state.flush_deferred_terminal_status_for_generation(
                    &self.id,
                    self.turn_generation,
                );
            }
        }
        let deferred_guard = DeferredTerminalGuard {
            state: Arc::clone(&state),
            id: id.clone(),
            turn_generation,
        };
        let outcome = turn.await;
        {
            let mut fences = lock(&state.write_fences);
            if fences.get(&id).is_some_and(|(generation, _)| *generation == turn_generation)
                && let Some((_, fence)) = fences.remove(&id) {
                fence.revoke();
            }
        }
        if let Some(signal) = turn_done_signal {
            signal.cancel();
        }
        let epoch_changed =
            state.service_epoch.load(Ordering::Acquire) != submit_service_epoch;
        if epoch_changed {
            // A sign-out or account/service switch happened while this turn was
            // in flight. Release local resource leases and suppress all late
            // side effects (artifact capture, worker commits, announcements,
            // title generation, drain kicks, and SessionResultSettled).
            if let Some(lease) = workspace_lease.as_mut() {
                lease.release();
            }
            if let Some(lease) = work_slot_lease.as_mut() {
                lease.revoke_business_write();
            }
            let lease_sqlite_target = work_slot_lease
                .as_ref()
                .and_then(crate::handle::work::WorkSlotLease::sqlite_target);
            drop(direct_business_write.take());
            if session_role == SessionRole::Worker {
                state.work_pool.teardown_worker_context(&state, &id, false);
            }
            if let Some((task_id, true)) = lease_sqlite_target {
                let pool_for_settle = Arc::clone(&state.work_pool);
                let _ = tokio::task::spawn_blocking(move || {
                    pool_for_settle.reconcile_running_task_status(
                        &task_id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                })
                .await;
            }
            if let Some(lease) = work_slot_lease.as_mut() {
                lease.release_slot_after_sqlite_settled();
            }
            let orphaned_claims =
                crate::handle::take_session_claims(&state.active_claims, &id);
            if !orphaned_claims.is_empty() {
                let queue = AcceptanceQueue::new(state.root.clone());
                for claim in orphaned_claims {
                    claim.heartbeat_cancel.cancel();
                    let _ = queue.cancel(&claim.receipt_id, now_ms());
                    state.work_pool.settle_task_status(
                        &claim.receipt_id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: claim.receipt_id,
                        state: ReceiptState::Cancelled,
                    });
                }
            }
            {
                let mut epochs = lock(&state.active_turn_service_epochs);
                if epochs.get(&id) == Some(&submit_service_epoch) {
                    epochs.remove(&id);
                }
            }
            state.clear_deferred_terminal_status(&id);
            if let Some(live) = lock(&state.live).get_mut(&id)
                && live.status.is_busy()
            {
                live.status = TurnStatus::Stopped;
                live.turn_started_at = None;
            }
            drop(deferred_guard);
            return;
        }
        match &outcome {
            Ok(LoopOutcome::Completed) => {
                tracing::debug!(
                    target: "flowy.prompt",
                    stage = "AgentHandle::submit_message",
                    session = %id,
                    ok = true,
                    "turn finished"
                );
            }
            Ok(loop_outcome) => {
                tracing::warn!(
                    target: "flowy.prompt",
                    stage = "AgentHandle::submit_message",
                    session = %id,
                    ok = false,
                    ?loop_outcome,
                    prompt_chars = prompt.model.chars().count(),
                    "turn finished"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.prompt",
                    stage = "AgentHandle::submit_message",
                    session = %id,
                    ok = false,
                    error = %error,
                    prompt_chars = prompt.model.chars().count(),
                    "turn finished"
                );
            }
        }
        let expected_sub =
            completed_submission.map(|s| format!("submission-{s:032x}"));
        let preflight_rejected = matches!(outcome, Ok(LoopOutcome::Failed))
            && engine.with_session(&id, |rec| matches!(&rec.status,
                flowy_agent_core::TurnState::Error {message} if message == super::DELIVERY_GATE_REJECTED
            )).unwrap_or(false);
        let marked_dep_requeue = expected_sub
            .as_deref()
            .is_some_and(|sub| state.take_dependency_requeue(&id, sub));
        let moved_dep_mid_turn = !matches!(outcome, Ok(LoopOutcome::Aborted))
            && session_role == SessionRole::Worker
            && dep_ctx_for_post.as_ref().is_some_and(|dep_ctx| {
                dep_ctx.spec.mode
                    == flowy_agent_core::DependencyMode::CurrentValid
                    // A committed delivery remains historical evidence if
                    // its predecessor changes after publication.
                    && expected_sub.as_deref().is_none_or(|sub| {
                        state.artifact_store.get().is_none_or(|store| {
                            matches!(store.has_delivery_marker(&id, sub), Ok(false))
                        })
                    })
                    && !matches!(
                        crate::handle::work::evaluate_predecessor(
                            &engine,
                            &state,
                            &AcceptanceQueue::new(state.root.clone()),
                            state.artifact_store.get(),
                            &dep_ctx.spec,
                            Some(dep_ctx.bound_version),
                        ),
                        crate::handle::work::PredecessorReadiness::Ready(_)
                    )
            });
        let dep_superseded = marked_dep_requeue || moved_dep_mid_turn;
        if dep_superseded {
            if let Some(sub) = expected_sub.as_deref() {
                let _ = engine.discard_uncommitted_delivery_commit(&id, sub);
            }
            if let Some(staged_log) = staged_intents_for_turn {
                let pending = std::mem::take(
                    &mut *staged_log.lock().unwrap_or_else(
                        std::sync::PoisonError::into_inner,
                    ),
                );
                if !pending.is_empty() {
                    let gate = crate::delivery::DeliveryStore::new(
                        state.root.join("delivery"),
                    );
                    let now = now_ms();
                    for (delivery_id, artifact_path, sha256) in pending {
                        let _ = gate.abort_intent(
                            &delivery_id,
                            &artifact_path,
                            &sha256,
                            "dependency_superseded",
                            now,
                        );
                    }
                }
            }
            if let Some(live) = lock(&state.live).get_mut(&id) {
                live.status = TurnStatus::Stopped;
                live.turn_started_at = None;
            }
            state.push_update(AgentUpdate::Session { id: id.clone() });
        } else if matches!(outcome, Ok(LoopOutcome::Completed)) {
            capture_turn_artifacts(
                &engine,
                &state,
                &id,
                completed_submission,
                &pool_task_id,
                &expected_write_paths_for_post,
            );
            if session_role == SessionRole::Worker {
                let sub_id = completed_submission
                    .map(|s| format!("submission-{s:032x}"));
                if let Some(worker_rec) = engine.session(&id)
                    && (core_access_mode == WorkAccessMode::ReadOnly
                        || (worker_rec.scoped_target_lock.is_none()
                            && !submission_invoked_mutating_file_tool(
                                &worker_rec.messages,
                                sub_id.as_deref(),
                            )))
                {
                    let cands =
                        crate::handle::target_scope::extract_candidates_from_readonly_messages(
                            &cwd,
                            &worker_rec.messages,
                            sub_id.as_deref(),
                            origin_message_id_for_post.as_deref(),
                        );
                    if !cands.is_empty() {
                        let _ = engine.record_target_candidates(
                            &id,
                            cands.clone(),
                        );
                        if let Some(root_id) =
                            session_root_id.as_deref()
                        {
                            let _ = engine.record_target_candidates(
                                root_id, cands,
                            );
                        }
                    }
                }
            }
        } else if !dep_superseded
            && (preflight_rejected || matches!(
                outcome,
                Ok(LoopOutcome::Aborted | LoopOutcome::WaitingForUser)
            ))
            && let Some(staged_log) = staged_intents_for_turn
        {
            let pending = std::mem::take(
                &mut *staged_log
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            if !pending.is_empty() {
                let live_delivery_failed =
                    lock(&state.live).get(&id).is_some_and(|session| {
                        matches!(session.status, TurnStatus::DeliveryFailed)
                    });
                let has_durable_commit =
                    expected_sub.as_deref().is_some_and(|sub| {
                        engine.session(&id).is_some_and(|rec| {
                            rec.delivery_commits
                                .iter()
                                .any(|commit| commit.submission_id == sub)
                        })
                    });
                if (preflight_rejected || !live_delivery_failed) && !has_durable_commit {
                    let gate = crate::delivery::DeliveryStore::new(
                        state.root.join("delivery"),
                    );
                    let reason = match &outcome {
                        Ok(LoopOutcome::WaitingForUser) => {
                            "turn_waiting_for_user"
                        }
                        _ if preflight_rejected => "delivery_unverified",
                        _ => "turn_aborted",
                    };
                    let now = now_ms();
                    for (delivery_id, artifact_path, sha256) in pending {
                        let _ = gate.abort_intent(
                            &delivery_id,
                            &artifact_path,
                            &sha256,
                            reason,
                            now,
                        );
                    }
                }
            }
        }
        // Release the directory lease, ScopedBusinessWrite token, and P0
        // ephemeral worker context strictly AFTER `turn.await` and artifact
        // capture. Keep the in-memory WorkSlotLease slot occupied until the
        // single `spawn_blocking` SQLite `work_queue` settlement below
        // finishes so no concurrent task can claim the same slot while
        // SQLite still marks `assigned_slot` as `running`.
        if let Some(lease) = workspace_lease.as_mut() {
            lease.release();
        }
        if let Some(lease) = work_slot_lease.as_mut() {
            lease.revoke_business_write();
        }
        let lease_sqlite_target = work_slot_lease
            .as_ref()
            .and_then(crate::handle::work::WorkSlotLease::sqlite_target);
        drop(direct_business_write.take());
        if session_role == SessionRole::Worker {
            state.work_pool.teardown_worker_context(
                &state,
                &id,
                matches!(outcome, Ok(LoopOutcome::WaitingForUser)),
            );
        }
        let (live_delivery_failed, live_verified_passed) = lock(&state.live)
            .get(&id)
            .map_or((false, None), |session| {
                (
                    matches!(session.status, TurnStatus::DeliveryFailed),
                    crate::handle::router::live_lines_verification_passed(
                        &session.projection.lines,
                    ),
                )
            });
        let TerminalGateVerdict {
            terminal_blocked,
            office_unverified_blocked,
            mut fallback_pool_status,
        } = evaluate_terminal_gate(TerminalGateInput {
            state: &state,
            record: matches!(outcome, Ok(LoopOutcome::Completed)).then(|| engine.session(&id)).flatten(),
            staged: None,
            session_id: &id,
            pool_task_id: &pool_task_id,
            cwd: &cwd,
            dependency_staging_output: dependency_staging_output.as_deref(),
            expected_sub: expected_sub.as_deref(),
            expected_write_paths_for_post: &expected_write_paths_for_post,
            dep_superseded,
            outcome: &outcome,
            live_delivery_failed,
            live_verified_passed,
        });
        tracing::debug!(
            target: "flowy.delivery_gate", stage = "settlement",
            task_ref = crate::handle::gate_trace::opaque(&pool_task_id),
            work_ref = crate::handle::gate_trace::opaque(&id),
            submission_ref = expected_sub.as_deref().map(crate::handle::gate_trace::opaque),
            terminal_blocked, office_unverified_blocked, dep_superseded,
            "terminal gate decision"
        );
            if office_unverified_blocked {
                if let Some(sub) = expected_sub.as_deref() {
                    let _ = engine.set_submission_outcome(
                        &id,
                        sub,
                        flowy_agent_core::SubmissionOutcome::Failed {
                            message: "DELIVERY_UNVERIFIED".to_owned(),
                        },
                    );
                }
                if let Some(session) = lock(&state.live).get_mut(&id) {
                    session.status = TurnStatus::DeliveryFailed;
                }
                state.stream_changed(&id);
                if let Some(root_id) = session_root_id.as_deref()
                    && root_id != id
                {
                    state.stream_changed(root_id);
                }
            }
            // A Worker started by an automation run reports through the run:
            // the host writes its result back itself, so neither the Router's
            // announcement nor a per-question result applies.
            let run_worker = session_role == SessionRole::Worker
                && session_root_id.as_deref().is_some_and(|root| {
                    root != id && AgentRuntime::is_run_worker(&engine, root, &id)
                });
            let capability_met = session_role == SessionRole::Worker
                && !dep_superseded
                && !preflight_rejected
                && !office_unverified_blocked
                && work_events::capability_goal_met(&engine, &id, expected_sub.as_deref());
            let is_worker_failure = (matches!(
                outcome,
                Ok(LoopOutcome::Failed) | Err(_)
            ) || office_unverified_blocked)
                && !capability_met;
            let saved_result = if !dep_superseded
                && !run_worker
                && session_role == SessionRole::Worker
                && (matches!(outcome, Ok(LoopOutcome::Completed))
                    || is_worker_failure
                    || capability_met)
                && let Some(root_id) = session_root_id.as_deref()
                && root_id != id
            {
                work_events::commit_worker_question_result(
                    &engine,
                    &state,
                    work_events::CommitResultInput {
                        router_id: root_id,
                        worker_id: &id,
                        receipt_id: None,
                        attempt_id: None,
                        submission_id: expected_sub.as_deref(),
                        is_error: is_worker_failure,
                        error_body: is_worker_failure.then(|| {
                            if office_unverified_blocked {
                                "DELIVERY_UNVERIFIED"
                            } else {
                                work_events::worker_failure_error_key(
                                    &engine,
                                    &id,
                                    expected_sub.as_deref(),
                                )
                            }
                        }),
                    },
                )
            } else {
                Ok(None)
            };
            let result_storage_failed = saved_result.is_err();
            if result_storage_failed {
                state.report_storage_error();
                // Leave the durable claim bound to the finished submission. Drain
                // recovery will post that result before it can claim this work again.
                lock(&state.active_claims).retain(|_, claim| {
                    claim.session_id != id
                        || Some(claim.submission_id.as_str())
                            != expected_sub.as_deref()
                });
            }
            let committed_is_error = saved_result
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .is_some_and(|c| c.record.is_error);
            if committed_is_error {
                fallback_pool_status = flowy_agent_store::WorkQueueStatus::Failed;
            }
            let pool_status_override = if !capability_met
                && (terminal_blocked
                    || live_delivery_failed
                    || committed_is_error)
            {
                Some(flowy_agent_store::WorkQueueStatus::Failed)
            } else if !capability_met
                && matches!(outcome, Ok(LoopOutcome::Aborted))
            {
                Some(flowy_agent_store::WorkQueueStatus::Cancelled)
            } else {
                None
            };
            let mut should_kick_drain = false;
            let mut inbox_flush_target: Option<String> = None;
            let mut sqlite_settled_via_claim = false;
            if matches!(outcome, Ok(LoopOutcome::WaitingForUser)) {
                // PendingCard::ToolApproval is durably persisted in
                // `history.json`. Complete the AcceptanceQueue receipt (matching
                // the Disambiguation handoff) so 30s lease expiry or a later
                // `DenyTool` never causes autonomous_drain to re-run this prompt.
                let matching_claims =
                    take_session_claims(&state.active_claims, &id);
                let state_for_wait = Arc::clone(&state);
                let lease_for_wait = lease_sqlite_target.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    for claim in matching_claims {
                        claim.heartbeat_cancel.cancel();
                        let queue =
                            AcceptanceQueue::new(state_for_wait.root.clone());
                        if queue
                            .complete(
                                &claim.receipt_id,
                                &claim.attempt_id,
                                now_ms(),
                            )
                            .unwrap_or(false)
                        {
                            state_for_wait.push_update(AgentUpdate::Receipt {
                                id: claim.receipt_id,
                                state: ReceiptState::Completed,
                            });
                        }
                    }
                    if let Some((task_id, true)) = lease_for_wait {
                        state_for_wait.work_pool.settle_task_status(
                            &task_id,
                            flowy_agent_store::WorkQueueStatus::Completed,
                        );
                    }
                })
                .await;
                sqlite_settled_via_claim = true;
                should_kick_drain =
                    state.autonomous_drain.load(Ordering::Acquire);
            } else if state.autonomous_drain.load(Ordering::Acquire)
                && let Some(harness) = weak_harness.upgrade()
            {
                if harness.has_owned_claim(&id, expected_sub.as_deref()) {
                    let has_durable_commit =
                        expected_sub.as_deref().is_some_and(|sub| {
                            engine.session(&id).is_some_and(|rec| {
                                rec.delivery_commits
                                    .iter()
                                    .any(|commit| commit.submission_id == sub)
                            })
                        });
                    // Only Home has a staging/commit boundary. Project edits
                    // keep their existing failed-workspace settlement policy.
                    let gate_rejected = preflight_rejected
                        || (dependency_staging_output.is_some() && office_unverified_blocked);
                    let completed = !dep_superseded && !gate_rejected
                        && (matches!(outcome, Ok(LoopOutcome::Completed))
                            || capability_met
                            || live_delivery_failed
                            || (matches!(outcome, Err(RunError::Storage(_)))
                                && has_durable_commit));
                    let error_hint = if dep_superseded {
                        Some("DEPENDENCY_SUPERSEDED".to_owned())
                    } else if gate_rejected {
                        Some(super::DELIVERY_GATE_REJECTED.to_owned())
                    } else if capability_met {
                        None
                    } else {
                        match &outcome {
                            Err(err) => Some(format!("{err}")),
                            _ => None,
                        }
                    };
                    let h = Arc::clone(&harness);
                    let claim_sid = id.clone();
                    let claim_sub = expected_sub.clone();
                    let finish_res = tokio::task::spawn_blocking(move || {
                        h.finish_accepted_if_owned(
                            &claim_sid,
                            claim_sub.as_deref(),
                            completed,
                            error_hint.as_deref(),
                            pool_status_override,
                        )
                    })
                    .await;
                    sqlite_settled_via_claim = matches!(
                        finish_res,
                        Ok(Ok(outcome)) if outcome.sqlite_settled
                    );
                }
                should_kick_drain = true;
                drop(harness);
            }
            if !sqlite_settled_via_claim
                && let Some((task_id, true)) = lease_sqlite_target
            {
                let pool_for_settle = Arc::clone(&state.work_pool);
                let _ = tokio::task::spawn_blocking(move || {
                    pool_for_settle.reconcile_running_task_status(
                        &task_id,
                        fallback_pool_status,
                    );
                })
                .await;
            }
            if let Some(lease) = work_slot_lease.as_mut() {
                lease.release_slot_after_sqlite_settled();
            }
            if !dep_superseded
                && session_role == SessionRole::Worker
                && crate::handle::router_tasks::settlement::current_update(&state,&engine,&id,expected_sub.as_deref(),None)
                && let Some(root_id) = session_root_id
                && root_id != id
            {
                let mut kind = match &outcome {
                    Ok(LoopOutcome::Completed) => {
                        work_events::WorkEventKind::Completed
                    }
                    Ok(LoopOutcome::WaitingForUser) => {
                        work_events::WorkEventKind::WaitingForUser
                    }
                    Ok(
                        LoopOutcome::Aborted | LoopOutcome::Failed,
                    )
                    | Err(_)
                        if capability_met =>
                    {
                        work_events::WorkEventKind::Completed
                    }
                    Ok(LoopOutcome::Aborted) => {
                        work_events::WorkEventKind::Cancelled
                    }
                    Ok(LoopOutcome::Failed) | Err(_) => {
                        work_events::WorkEventKind::Failed
                    }
                };
                let committed = saved_result.ok().flatten();
                if kind == work_events::WorkEventKind::Completed
                    && !capability_met
                    && (terminal_blocked
                        || committed.as_ref().is_some_and(|c| c.record.is_error))
                {
                    kind = work_events::WorkEventKind::Failed;
                }
                let contract_revision = engine
                    .with_session(&id, |rec| {
                        expected_sub
                            .as_deref()
                            .and_then(|sub| {
                                rec.submission_revisions.get(sub).copied()
                            })
                            .or_else(|| {
                                rec.work_contract.as_ref().map(|c| c.revision)
                            })
                    })
                    .flatten();
                let (origin_message_id, result_key) =
                    committed.as_ref().map_or((None, None), |res| {
                        (
                            res.record.origin_message_id.clone(),
                            Some(res.record.result_key.clone()),
                        )
                    });
                // S2: Committed results render immediately without LLM round trips.
                // Only invoke optional `[WorkEventBatch]` synthesis for failed tasks
                // or multi-result / artifact-only same-origin summaries. Never wake
                // Router announcements for unattributed non-legacy commits.
                let unattributed_non_legacy = committed.as_ref().is_some_and(
                    |res| {
                        !res.record.delivered_to_chat
                            && !res.record.legacy_fallback
                    },
                );
                let parked_disambig = kind == work_events::WorkEventKind::Completed
                    && !result_storage_failed
                    && !run_worker
                    && !unattributed_non_legacy
                    && work_events::try_park_readonly_disambiguation_for_worker(
                        &engine,
                        &state,
                        &root_id,
                        &id,
                        expected_sub.as_deref(),
                        committed.as_ref().map(|res| res.record.result_key.as_str()),
                    );
                let needs_optional_summary = !result_storage_failed
                    && !run_worker
                    && !parked_disambig
                    && !unattributed_non_legacy
                    && matches!(
                        kind,
                        work_events::WorkEventKind::Completed
                            | work_events::WorkEventKind::Failed
                    )
                    && work_events::worker_needs_optional_summary(
                        &engine,
                        &root_id,
                        &id,
                        origin_message_id.as_deref(),
                        kind,
                        committed.as_ref().map(|res| &res.record),
                    );
                let goal_wake = !run_worker
                    && work_events::worker_goal_needs_wake(
                        &engine, &root_id, &id,
                    );
                if needs_optional_summary {
                    work_events::push_worker_work_event(
                        &state,
                        &root_id,
                        work_events::WorkEvent {
                            worker_id: id.clone(),
                            submission_id: expected_sub,
                            contract_revision,
                            origin_message_id,
                            result_key,
                            kind,
                            observed_at_ms: now_ms(),
                        },
                        Some(engine.as_ref()),
                    );
                    inbox_flush_target = Some(root_id);
                } else if goal_wake {
                    inbox_flush_target = Some(root_id);
                }
            } else if session_role == SessionRole::Router {
                let harness = weak_harness.upgrade();
                if is_router_announcement {
                    // A failed announcement keeps its batch for a retry, so a
                    // finished Worker's result is never dropped silently.
                    let failed =
                        !matches!(&outcome, Ok(LoopOutcome::Completed));
                    match harness.as_ref() {
                        Some(harness) => work_events::settle_announcement(
                            harness,
                            &id,
                            failed,
                            expected_sub.as_deref(),
                        ),
                        None => work_events::clear_announcement_in_flight(
                            &state, &id,
                        ),
                    }
                }
                if harness.is_some() {
                    inbox_flush_target = Some(id.clone());
                }
            }
            // Claim in-flight sidecar title ownership BEFORE releasing the
            // deferred terminal guard so T#1 remains continuously in
            // `active_turn_ids` across the RunFence -> generate_title handoff.
            let title_claim = if matches!(outcome, Ok(LoopOutcome::Completed))
                && let Some(signal) = title_signal.as_ref()
                && let Some(harness) = weak_harness.upgrade()
            {
                observer::try_claim_auto_title_in_epoch(
                    &harness,
                    &id,
                    signal,
                    submit_service_epoch,
                )
            } else {
                None
            };
            // Release deferred terminal status AFTER result commits, queue claims,
            // and WorkEventBatch announcement reconciliation, and BEFORE syncing
            // pending WaitingForUser cards or waking inbox/drain queues.
            drop(deferred_guard);
            if session_role != SessionRole::Worker
                && !matches!(outcome, Ok(LoopOutcome::WaitingForUser))
                && let Some(sub) = completed_submission
            {
                let sub_key = format!("submission-{sub:032x}");
                crate::handle::router::space_state::remove_turn_workspace_scope(
                    &state.root,
                    &id,
                    &sub_key,
                );
            }
            if session_role == SessionRole::Router {
                let reconcile_state = Arc::clone(&state);
                let reconcile_engine = Arc::clone(&engine);
                let reconcile_id = id.clone();
                if let Ok(Err(_)) = tokio::task::spawn_blocking(move || {
                    crate::handle::router::space_state::reconcile_pending_fold(
                        &reconcile_state,
                        &reconcile_engine,
                        &reconcile_id,
                    )
                })
                .await
                {
                    state.report_storage_error();
                }
            }
            if session_role == SessionRole::Router
                && !matches!(outcome, Ok(LoopOutcome::WaitingForUser))
                && engine
                    .with_session(&id, |rec| {
                        !rec.pending_cards.is_empty()
                            && rec.status == TurnState::WaitingForUser
                    })
                    .unwrap_or(false)
            {
                if let Some(live) = lock(&state.live).get_mut(&id)
                    && !live.status.is_busy()
                {
                    live.status = TurnStatus::WaitingForUser;
                    if matches!(
                        live.projection.lines.last(),
                        Some(ChatLine::Status { text })
                            if text == TurnStatus::Stopped.key()
                    ) {
                        live.projection.lines.pop();
                        live.projection.mark_structural_mutation();
                    }
                }
                state.push_update(AgentUpdate::Session { id: id.clone() });
                state.push_update(AgentUpdate::Sessions);
            }
            if let Some(target_router) = inbox_flush_target
                && let Some(harness) = weak_harness.upgrade()
            {
                work_events::schedule_router_inbox_flush(
                    &harness,
                    &target_router,
                );
            }
            if should_kick_drain
                && let Some(harness) = weak_harness.upgrade()
            {
                harness.kick_autonomous_drain();
            }
            if let (Some(signal), Some(claim)) = (title_signal, title_claim) {
                tracing::debug!(
                    target: "flowy.prompt",
                    stage = "AgentHandle::generate_title",
                    session = %id,
                    "sidecar LLM"
                );
                observer::generate_title(
                    observer::AutoTitleRequest {
                        weak_harness,
                        engine,
                        state,
                        config,
                        signal,
                        id,
                        prompt: title_prompt,
                        expected_epoch: submit_service_epoch,
                    },
                    claim,
                )
                .await;
            }
    });
}
