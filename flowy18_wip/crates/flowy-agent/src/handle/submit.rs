//! Turn submission, tool/skill prompt assembly, and streaming execution dispatch.

mod activation;
mod admission;
mod delivery_preflight;
pub(super) const DELIVERY_GATE_REJECTED: &str =
    "DELIVERY_UNVERIFIED: NEEDS_VERIFICATION";
mod mutated_paths;
mod prompt_assembly;
mod run_config;
mod staging_lifecycle;
mod terminal_gate;
#[cfg(not(test))]
mod turn_settlement;
#[cfg(test)]
pub(in crate::handle) mod turn_settlement;
mod verify_and_disambiguation;

use std::ops::ControlFlow;
use std::sync::Arc;

use flowy_agent_core::{
    AcceptanceQueue, PromptSubmission, ReceiptState, RunError, SessionRole,
    TurnScope, echo_stream_fn,
    types::{MessageSource, Role},
};

#[cfg(any(test, feature = "test-support"))]
use super::SubmissionSelection;
use super::approval_gate::TurnStartPolicy;
use super::guards::{PreStagedWorkerProviders, normalize_cwd_key};
use super::observer::{self, persist_index};
use super::{
    AcceptedClaim, AgentRuntime, AgentUpdate, ResumedSubmission,
    RouterTurnSubmissionContext, lock, log_storage_io_error,
};

#[cfg(test)]
pub(super) use run_config::map_capability_workspace_err;

use self::activation::{LiveTurnStart, activate_session};
use self::admission::AdmittedTurn;
use self::prompt_assembly::{AssembledTurnPrompt, PromptAssemblyInput};
use self::run_config::{BuiltRunConfig, RunConfigBuildInput, RunConfigOutcome};
use self::turn_settlement::{TurnSettlementSpec, spawn_turn_settlement};

/// A Home worker can finish its queue attempt while still owing files.
/// Preserve Partial in the session; use the same predicate during replay.
pub(super) fn committed_partial_worker(
    record: &flowy_agent_core::SessionRecord,
    sub: &str,
) -> bool {
    record.origin == flowy_agent_core::SessionOrigin::Home
        && record.role == SessionRole::Worker
        && matches!(
            record.submission_outcomes.get(sub),
            Some(flowy_agent_core::SubmissionOutcome::Partial { .. })
        )
        && record.delivery_commits.iter().any(|c| {
            c.submission_id == sub
                && c.completed_successfully
                && record.messages.iter().flat_map(|m| &m.content).any(|block| {
                    matches!(block, flowy_agent_core::types::ContentBlock::ToolResult { artifact: Some(receipt), .. }
                        if receipt.session_id == record.id && receipt.submission_id == sub
                            && c.artifact_ids.contains(&receipt.artifact_id)
                            && crate::handle::work::is_deterministic_office_extension(std::path::Path::new(&receipt.display_name)))
                })
        })
}

fn resumed_worker_dependency(
    engine: &super::Engine,
    state: &super::HostState,
    worker: &super::SessionRecord,
    receipt_id: Option<&str>,
) -> Result<Option<super::work::DependencyContext>, &'static str> {
    use super::work::PredecessorReadiness;

    let queue = AcceptanceQueue::new(state.root.clone());
    let dependency = if let Some(id) = receipt_id {
        // Parking a disambiguation card completes its receipt. Its resumed
        // turn has a new submission id but still owns the original dispatch.
        let receipt = queue
            .get(id)
            .map_err(|_| "notice.session_storage_failed")?
            .filter(|r| {
                r.strict_target
                    && !r.dead
                    && !r.cancelled
                    && !r.quarantined
                    && r.submission_id.as_deref().is_some_and(|sub| {
                        super::work::receipt_matches_submission(worker, sub, r)
                    })
            })
            .ok_or("notice.card_selection_invalid")?;
        if receipt.dispatch_fingerprint.is_none()
            && receipt.dependency.is_none()
            && worker.dependency.is_some()
            && worker.receipt_attributions.keys().any(|other| other != id)
        {
            return Err("notice.card_selection_invalid");
        }
        super::work::effective_receipt_dependency(engine, &receipt)
    } else {
        worker.dependency.clone()
    };
    let Some(dep) = dependency else {
        return Ok(None);
    };
    if receipt_id.is_some() {
        let router = worker
            .root_session_id
            .as_deref()
            .ok_or("notice.card_selection_invalid")?;
        super::router::verify_child_ownership(
            engine,
            router,
            &dep.depends_on_work_id,
        )
        .map_err(|_| "notice.agent_failed")?;
    }
    match super::work::evaluate_predecessor(
        engine,
        state,
        &queue,
        state.artifact_store.get(),
        &dep,
        None,
    ) {
        PredecessorReadiness::Ready(ctx) => Ok(Some(ctx)),
        _ if receipt_id.is_none() => Ok(None),
        PredecessorReadiness::Waiting => Err("notice.agent_busy"),
        PredecessorReadiness::Invalid(_) => Err("notice.agent_failed"),
    }
}

#[derive(Default)]
pub(super) struct TargetedSubmitRequest<'a> {
    pub(super) explicit_session_id: Option<&'a str>,
    pub(super) text: &'a str,
    pub(super) structured_submission: Option<PromptSubmission>,
    pub(super) direct_user_raw_digest: Option<[u8; 32]>,
    pub(super) submission: Option<u128>,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) selection: Option<SubmissionSelection<'a>>,
    pub(super) pending_claim: Option<AcceptedClaim>,
    pub(super) reserved_slot: Option<crate::handle::work::WorkSlotLease>,
    pub(super) reply_to_object_id: Option<&'a str>,
    pub(super) resumed: Option<ResumedSubmission>,
    pub(super) pre_staged: Option<PreStagedWorkerProviders>,
    pub(super) turn_scope: Option<TurnScope>,
}

impl AgentRuntime {
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn submit_message_with_selection(
        self: &Arc<Self>,
        text: &str,
        submission: Option<u128>,
        selection: Option<SubmissionSelection<'_>>,
    ) -> Result<String, &'static str> {
        let pre_staged = self.pre_stage_worker_providers(None);
        let _dispatch = lock(&self.state.dispatch);
        self.submit_message_targeted_with_staged(TargetedSubmitRequest {
            text,
            submission,
            selection,
            pre_staged,
            ..Default::default()
        })
    }

    pub(super) fn submit_targeted_request(
        self: &Arc<Self>,
        mut req: TargetedSubmitRequest<'_>,
    ) -> Result<String, &'static str> {
        req.pre_staged =
            self.pre_stage_worker_providers(req.explicit_session_id);
        let _dispatch = lock(&self.state.dispatch);
        self.submit_message_targeted_with_staged(req)
    }

    pub(super) fn submit_message_targeted(
        self: &Arc<Self>,
        explicit_session_id: Option<&str>,
        text: &str,
        submission: Option<u128>,
        pending_claim: Option<AcceptedClaim>,
        reply_to_object_id: Option<&str>,
        resumed: Option<ResumedSubmission>,
    ) -> Result<String, &'static str> {
        self.submit_targeted_request(TargetedSubmitRequest {
            explicit_session_id,
            text,
            submission,
            pending_claim,
            reply_to_object_id,
            resumed,
            ..Default::default()
        })
    }

    pub(super) fn submit_message_targeted_locked(
        self: &Arc<Self>,
        explicit_session_id: Option<&str>,
        text: &str,
        submission: Option<u128>,
        pending_claim: Option<AcceptedClaim>,
        reply_to_object_id: Option<&str>,
        resumed: Option<ResumedSubmission>,
    ) -> Result<String, &'static str> {
        self.submit_request_locked(TargetedSubmitRequest {
            explicit_session_id,
            text,
            submission,
            pending_claim,
            reply_to_object_id,
            resumed,
            ..Default::default()
        })
    }

    pub(super) fn submit_request_locked(
        self: &Arc<Self>,
        mut req: TargetedSubmitRequest<'_>,
    ) -> Result<String, &'static str> {
        if req.pre_staged.is_none() {
            req.pre_staged =
                req.resumed.as_mut().and_then(|item| item.pre_staged.take());
        }
        self.submit_message_targeted_with_staged(req)
    }

    fn submit_message_targeted_with_staged(
        self: &Arc<Self>,
        mut req: TargetedSubmitRequest<'_>,
    ) -> Result<String, &'static str> {
        self.state.work_pool.ensure_execution_authority()?;
        if !self.can_execute_target(req.explicit_session_id) {
            return Err("notice.history_outside_chat");
        }
        let reserved_slot = req.reserved_slot.take();
        let AdmittedTurn {
            engine,
            id,
            core_session,
            submit_service_epoch,
            text,
            submission,
            effective_submission,
            effective_turn_scope,
            direct_user_raw_digest,
            reply_to_object_id,
            mut pending_claim,
            mut resumed,
            pre_staged,
            is_router_announcement,
            is_card_resume,
        } = match self.admit_submission_locked(req)? {
            ControlFlow::Break(session_id) => return Ok(session_id),
            ControlFlow::Continue(turn) => turn,
        };
        let state = &self.state;
        let config = lock(&self.config).clone();
        let resumed_scoped_write_targets = resumed
            .as_ref()
            .map_or_default(|item| item.scoped_write_targets.clone());
        let AssembledTurnPrompt {
            skills,
            mut prepared_attachments,
            effective_submission,
            mut prompt,
            active_skills,
            active_skill_ids,
            inherited_skills,
            authorized_attachments,
            skip_push_user_line,
            skip_contract_evolve,
            preserve_turn_denial,
            preserve_tool_approval,
            force_reconfirm_tools,
            turn_dispatch_receipt_id,
            turn_attribution,
            turn_id,
            is_background_announcement,
            is_internal_event_turn,
            skip_auto_title,
            pre_resolved_contract,
            user_display_text,
            title_prompt,
        } = self.assemble_turn_prompt(PromptAssemblyInput {
            skills: self.admitted_skills(pre_staged.as_ref())?,
            id: &id,
            core_session: &core_session,
            text,
            effective_submission,
            pending_claim: pending_claim.as_ref(),
            resumed: resumed.as_mut(),
            is_router_announcement,
        })?;
        prompt.approved_shell =
            resumed.as_mut().and_then(|item| item.approved_shell.take());
        let cwd = self.resolve_session_cwd(&id, &core_session);
        let cwd_key = normalize_cwd_key(&cwd);
        state.approvals.prepare_for_turn_start(
            &id,
            TurnStartPolicy {
                preserve_turn_denial,
                preserve_tool_approval,
                clear_pending_approvals: !is_card_resume
                    && core_session.pending_cards.is_empty(),
            },
        );
        let effective_dep_ctx = match &pending_claim {
            Some(claim) => claim.dependency_context.clone(),
            None if core_session.role == SessionRole::Worker => {
                resumed_worker_dependency(
                    &engine,
                    state,
                    &core_session,
                    turn_dispatch_receipt_id.as_deref(),
                )?
            }
            None => None,
        };
        let claim_expected_deliverables = pending_claim
            .as_ref()
            .map_or_default(|claim| claim.expected_deliverables.clone());
        let pool_task_id = pending_claim
            .as_ref()
            .map(|claim| claim.receipt_id.clone())
            .or_else(|| submission.map(|s| format!("submission-{s:032x}")))
            .unwrap_or_else(|| format!("turn-{turn_id}"));
        let effective_write_paths = pending_claim
            .as_ref()
            .filter(|claim| !claim.expected_write_paths.is_empty())
            .map_or(resumed_scoped_write_targets, |claim| {
                claim.expected_write_paths.clone()
            });
        let workspace_lock_scope = self.workspace_lock_scope_for_session(
            &id,
            &cwd,
            &effective_write_paths,
        );
        let BuiltRunConfig {
            write_fence,
            mut run_config,
            dependency_staging_output,
            staged_intents_for_turn,
            recorded_router_context_key,
            mut work_slot_lease,
            direct_business_write,
        } = match self.build_turn_run_config(RunConfigBuildInput {
            reserved_slot,
            engine: &engine,
            config: &config,
            id: id.clone(),
            core_session: &core_session,
            cwd: cwd.clone(),
            cwd_key,
            text,
            user_display_text: &user_display_text,
            submission,
            output_submission: prompt
                .approved_shell
                .as_ref()
                .and_then(|call| call.output_submission)
                .or(submission),
            reply_to_object_id,
            turn_id: &turn_id,
            prompt_source: &prompt.source,
            is_router_announcement,
            is_internal_event_turn,
            skip_push_user_line,
            skip_contract_evolve,
            preserve_tool_approval,
            force_reconfirm_tools,
            turn_dispatch_receipt_id: &turn_dispatch_receipt_id,
            turn_attribution: &turn_attribution,
            effective_submission: &effective_submission,
            skills: &skills,
            active_skills,
            active_skill_ids,
            inherited_skills,
            authorized_attachments,
            pre_resolved_contract,
            claim_expected_deliverables: &claim_expected_deliverables,
            effective_write_paths: &effective_write_paths,
            effective_dep_ctx: &effective_dep_ctx,
            pre_staged,
            pool_task_id: pool_task_id.clone(),
            workspace_lock_scope: &workspace_lock_scope,
            confirmed_turn_scope: effective_turn_scope.as_ref(),
            pending_claim: &mut pending_claim,
            prepared_attachments: &mut prepared_attachments,
        })? {
            RunConfigOutcome::Ready(built) => *built,
            RunConfigOutcome::ParkedDisambiguation(parked) => {
                return Ok(parked);
            }
        };
        if let Some(call) = &prompt.approved_shell {
            let hook = run_config
                .pre_tool_hook
                .take()
                .ok_or("notice.approval_hash_mismatch")?;
            run_config.pre_tool_hook = Some(guard_shell_replay(hook, call));
        }
        let workspace_lease =
            if let Some(access_mode) = self.session_access_mode(&id) {
                self.settle_finishing_workspace_lease(
                    &engine,
                    &cwd,
                    access_mode,
                    &workspace_lock_scope,
                );
                Some(
                    state
                        .workspace_locks
                        .try_acquire_with_scope(
                            &cwd,
                            access_mode,
                            workspace_lock_scope,
                            &id,
                        )
                        .ok_or("notice.agent_busy")?,
                )
            } else {
                None
            };
        tracing::debug!(
            target: "flowy.prompt",
            stage = "AgentHandle::submit_message",
            session = %id,
            live = config.api_key.is_some(),
            model = %config.model,
            base_url = %config.base_url,
            "→ Engine::start_with_config"
        );
        let pinned_fallback_rev = pending_claim
            .as_ref()
            .and_then(|claim| claim.expected_task_version);
        let worker_fallback_revision = (core_session.role
            == SessionRole::Worker
            && run_config.work_contract.is_none())
        .then(|| {
            run_config::compute_worker_fallback_revision(
                &core_session,
                pinned_fallback_rev,
                is_card_resume,
                skip_contract_evolve,
            )
        });
        if run_config.work_contract.is_none()
            && core_session.role == SessionRole::Worker
            && !claim_expected_deliverables.is_empty()
        {
            let mut contract =
                crate::verify::BriefContract::from_brief_with_required(
                    text,
                    &claim_expected_deliverables,
                );
            contract.revision = worker_fallback_revision.unwrap_or(1).max(1);
            let mut wc = contract.to_work_contract();
            wc.goal_capability = core_session
                .work_contract
                .as_ref()
                .and_then(|existing| existing.goal_capability.clone());
            run_config.work_contract = Some(wc);
        }
        let evolved_worker_ver = run_config
            .work_contract
            .as_ref()
            .filter(|_| core_session.role == SessionRole::Worker)
            .map(|wc| wc.revision)
            .or(worker_fallback_revision);
        if self.service_epoch() != submit_service_epoch {
            return Err("notice.agent_busy");
        }
        let resolved_route_key = self.ensure_session_route_allowed(&id)?;
        if let Some(claim) = &pending_claim
            && claim.receipt_id.starts_with("assignment-accepted-")
        {
            self.activate_plan_claim(
                claim,
                work_slot_lease.as_mut(),
                &id,
                evolved_worker_ver,
            )?;
        }
        if let Some(lease) = work_slot_lease.as_mut() {
            lease.bind_execution()?;
        }
        lock(&state.active_turn_service_epochs)
            .insert(id.clone(), submit_service_epoch);
        let mut recorded_in_memory_scope_key: Option<String> = None;
        if let Some(scope) = effective_turn_scope {
            if let Some(sub) = submission {
                let sub_key = format!("submission-{sub:032x}");
                super::router::space_state::record_turn_workspace_scope_with_engine(
                    &state.root,
                    &id,
                    &sub_key,
                    super::router::space_state::TurnWorkspaceScope::from_turn_scope(
                        &scope,
                    ),
                    &engine,
                );
                recorded_in_memory_scope_key = Some(sub_key);
            }
            prompt = prompt.with_turn_scope(scope);
        }
        let stream = config
            .api_key
            .is_none()
            .then(|| echo_stream_fn(user_display_text.clone()));
        let turn = engine
            .start_with_config(
                id.clone(),
                prompt.clone(),
                run_config,
                stream,
                submission,
            )
            .map_err(|error| {
                if let Some(sub_key) = recorded_in_memory_scope_key.as_deref() {
                    super::router::space_state::remove_turn_workspace_scope(
                        &state.root,
                        &id,
                        sub_key,
                    );
                }
                let mut epochs = lock(&state.active_turn_service_epochs);
                if epochs.get(&id) == Some(&submit_service_epoch) {
                    epochs.remove(&id);
                }
                drop(epochs);
                if let Some(sub_key) = recorded_router_context_key.as_deref() {
                    state.record_router_turn_submission(
                        &id,
                        sub_key,
                        RouterTurnSubmissionContext::default(),
                    );
                }
                if let RunError::Storage(storage_error) = &error {
                    log_storage_io_error(
                        "start agent turn",
                        &flowy_agent_core::SessionIndex::path(&state.root),
                        storage_error,
                    );
                }
                match error {
                    RunError::Storage(_) => "notice.session_storage_failed",
                    RunError::Busy => "notice.agent_busy",
                    _ => "notice.agent_failed",
                }
            })?;
        if let Some(lease) = work_slot_lease.as_mut() {
            lease.mark_started();
        }
        if let Some(ref route_key) = resolved_route_key
            && let Err(error) =
                self.persist_session_route_key(&engine, &id, route_key)
        {
            drop(turn);
            let _ = engine.request_cancel(&id);
            let mut epochs = lock(&state.active_turn_service_epochs);
            if epochs.get(&id) == Some(&submit_service_epoch) {
                epochs.remove(&id);
            }
            drop(epochs);
            if let Some(claim) = pending_claim {
                claim.heartbeat_cancel.cancel();
            }
            return Err(error);
        }
        if let Some(promo) = prepared_attachments {
            promo.commit();
        }
        let turn_dispatch_receipt_absent = turn_dispatch_receipt_id.is_none();
        let is_user_prompt_source =
            matches!(prompt.source, MessageSource::User);
        let user_message_id = if skip_push_user_line {
            None
        } else if let Some(sub_val) = submission {
            Some(format!("submission-{sub_val:032x}"))
        } else {
            engine
                .with_session(&id, |rec| {
                    rec.messages
                        .iter()
                        .rev()
                        .find(|msg| {
                            msg.role == Role::User
                                && matches!(msg.source, MessageSource::User)
                                && !observer::is_internal_resume_message(msg)
                        })
                        .map(|msg| msg.id.clone())
                })
                .flatten()
        };
        if is_user_prompt_source
            && !skip_push_user_line
            && turn_dispatch_receipt_absent
            && core_session.role == SessionRole::Router
            && let (Some(message), Some(input)) =
                (&user_message_id, effective_submission.as_ref())
        {
            state.attach_user_files(&id, input, submit_service_epoch);
            state
                .guardian
                .record(&id, message, input, submit_service_epoch);
        }
        let persisted_user_submission = if !skip_push_user_line
            && !matches!(
                prompt.source,
                MessageSource::SystemEvent { .. } | MessageSource::CardResume
            ) {
            effective_submission
        } else {
            None
        };
        if let Some(rev) = worker_fallback_revision
            && let Some(sub_val) = submission
        {
            let sub_id = format!("submission-{sub_val:032x}");
            let _ = engine.record_submission_revision(&id, &sub_id, rev);
        }
        if let Some(ver) = evolved_worker_ver.filter(|&v| v > 0) {
            lock(&state.worker_task_versions)
                .entry(id.clone())
                .and_modify(|cur| *cur = (*cur).max(ver))
                .or_insert(ver);
        }
        let turn_generation = state.arm_deferred_terminal_status(&id);
        let (fallback_title, title_signal) = {
            let mut live = lock(&state.live);
            let Some(session) = live.get_mut(&id) else {
                drop(live);
                state.clear_deferred_terminal_status(&id);
                write_fence.revoke();
                drop(turn);
                let _ = engine.request_cancel(&id);
                if let Some(claim) = pending_claim {
                    claim.heartbeat_cancel.cancel();
                }
                return Err("notice.agent_failed");
            };
            let title = activate_session(
                session,
                LiveTurnStart {
                    is_background_announcement,
                    turn_dispatch_receipt_id,
                    clear_dispatch_receipt: !is_internal_event_turn
                        && prompt.display.as_deref() != Some(""),
                    skip_push_user_line,
                    user_display_text: &user_display_text,
                    user_message_id,
                    persisted_user_submission,
                    skip_auto_title,
                    can_generate_title: config.api_key.is_some(),
                },
            );
            drop(live);
            title
        };
        {
            let mut fences = lock(&state.write_fences);
            if let Some((_, previous)) =
                fences.insert(id.clone(), (turn_generation, write_fence))
            {
                previous.revoke();
            }
        }
        if let (Some(expected_digest), Some(sub_val)) =
            (direct_user_raw_digest, submission)
            && !skip_push_user_line
            && resumed.is_none()
            && pending_claim.is_none()
            && !is_router_announcement
            && core_session.role == SessionRole::Router
            && is_user_prompt_source
            && turn_dispatch_receipt_absent
            && self.service_epoch() == submit_service_epoch
        {
            self.attest_persisted_user_message(
                &engine,
                &id,
                sub_val,
                expected_digest,
                submit_service_epoch,
            );
        }
        if let Some(title) = fallback_title
            && engine.set_session_title(&id, title, true).is_err()
        {
            state.report_storage_error();
        }
        if persist_index(state).is_err() {
            state.report_storage_error();
        }
        let expected_write_paths_for_post = effective_write_paths;
        let turn_done_signal = if let Some(claim) = pending_claim {
            let hb = claim.heartbeat_cancel.clone();
            let receipt_id = claim.receipt_id.clone();
            lock(&state.active_claims).insert(receipt_id.clone(), claim);
            state.push_update(AgentUpdate::Receipt {
                id: receipt_id,
                state: ReceiptState::Running,
            });
            Some(hb)
        } else {
            None
        };
        state.push_update(AgentUpdate::Session { id: id.clone() });
        state.push_update(AgentUpdate::Sessions);
        let state = Arc::clone(state);
        let weak_harness = Arc::downgrade(self);
        let receipt = id.clone();
        let completed_submission = submission;
        let session_role = core_session.role;
        let core_access_mode = core_session.access_mode;
        let origin_message_id_for_post = turn_attribution.origin_message_id;
        let session_root_id = core_session.root_session_id;
        let dep_ctx_for_post = effective_dep_ctx;
        spawn_turn_settlement(
            &self.runtime,
            turn,
            TurnSettlementSpec {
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
                workspace_lease,
                work_slot_lease,
                direct_business_write,
                title_signal,
                title_prompt,
            },
        );
        Ok(receipt)
    }

    fn ensure_active_session_locked(&self) -> Result<String, &'static str> {
        let active = lock(&self.state.active).clone();
        if let Some(id) = active
            && lock(&self.state.live).contains_key(&id)
        {
            return Ok(id);
        }
        let workspace = lock(&self.state.workspace_for_new_sessions).clone();
        let origin = lock(&self.state.origin_for_new_sessions).clone();
        self.create_session_inner(origin, workspace, true)
    }
}

/// The host supplies the first invocation. If the model repeats it in the
/// same turn, return a tool error instead of executing or parking it again.
fn guard_shell_replay(
    inner: flowy_agent_core::PreToolHook,
    call: &flowy_agent_core::ApprovedShellCall,
) -> flowy_agent_core::PreToolHook {
    use super::guards::canonical_tool_args_hash;
    let tool = call.tool_name.clone();
    let hash = canonical_tool_args_hash(&tool, &call.arguments);
    let seen = std::sync::atomic::AtomicBool::new(false);
    Arc::new(move |id, name, args| {
        if name == tool
            && canonical_tool_args_hash(name, args) == hash
            && seen.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return flowy_agent_core::PreToolDecision::Deny {
                reason: "The approved command was already attempted. Use the previous tool result; do not repeat it.".to_owned(),
            };
        }
        inner(id, name, args)
    })
}

#[test]
fn approved_shell_replay_blocks_duplicates_but_checks_changed_commands() {
    use flowy_agent_core::PreToolDecision;
    let call = flowy_agent_core::ApprovedShellCall {
        tool_name: "powershell".into(),
        arguments: serde_json::json!({"command": "echo original"}),
        output_submission: Some(1),
    };
    let guarded = guard_shell_replay(
        Arc::new(|_, _, args| {
            if args["command"] == "echo original" {
                PreToolDecision::Allow
            } else {
                PreToolDecision::Deny {
                    reason: "changed".into(),
                }
            }
        }),
        &call,
    );
    assert_eq!(
        guarded("1", &call.tool_name, &call.arguments),
        PreToolDecision::Allow
    );
    assert!(matches!(
        guarded("2", &call.tool_name, &call.arguments),
        PreToolDecision::Deny { .. }
    ));
    assert_eq!(
        guarded(
            "3",
            &call.tool_name,
            &serde_json::json!({"command":"echo changed"})
        ),
        PreToolDecision::Deny {
            reason: "changed".into()
        }
    );
}
