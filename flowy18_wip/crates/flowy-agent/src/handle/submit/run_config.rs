//! Role-scoped `EngineConfig`, `ToolRegistry`, provider mounting, and `PreToolHook` construction.

mod card_resume_scope;
#[cfg(test)]
mod card_resume_scope_tests;
mod read_delegate;
#[cfg(test)]
mod read_delegate_tests;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    Engine, EngineConfig, PromptSubmission, SessionOrigin, SessionRecord,
    SessionRole, ThinkingLevel, ToolProviderContext, WorkAccessMode,
    types::MessageSource,
};

use crate::handle::guards::{
    AuthorizedReadAttachments, PreStagedWorkerProviders, PreToolHookSpec,
    build_reviewed_hook, merge_staged_providers, mount_tool_providers,
    normalize_cwd_key, read_only_tool_registry_with_attachments,
    scoped_write_tool_registry, session_working_directory,
    stage_tool_providers,
};
use crate::handle::prompt_graph::{
    WorkerPromptMode, WorkerPromptSpec, build_worker_system_prompt,
    production_dispatch_note, step_goal_note,
};
use crate::handle::{
    AcceptedClaim, AgentRuntime, HostState, RouterTurnSubmissionContext,
    engine_config, lock, router,
};

use super::verify_and_disambiguation::{
    WriteVerifyConfigInput, WriteVerifyConfigOutcome, append_dynamic_tail,
};

pub(super) fn compute_worker_fallback_revision(
    core_session: &SessionRecord,
    pinned_fallback_rev: Option<u32>,
    is_card_resume: bool,
    skip_contract_evolve: bool,
) -> u32 {
    if let Some(pinned) = pinned_fallback_rev {
        return pinned.max(1);
    }
    let base_max = core_session.current_task_version();
    if is_card_resume || skip_contract_evolve {
        base_max.max(1)
    } else {
        base_max + 1
    }
}

fn register_builtin_web_tools(
    state: &HostState,
    registry: &flowy_agent_core::ToolRegistry,
    session_id: &str,
) {
    registry.register(state.web_search_tool());
    registry.register(state.web_fetch_tool(session_id));
}

pub(super) struct RunConfigBuildInput<'a> {
    pub(super) engine: &'a Arc<Engine>,
    pub(super) config: &'a crate::LlmConfig,
    pub(super) id: String,
    pub(super) core_session: &'a SessionRecord,
    pub(super) cwd: PathBuf,
    pub(super) cwd_key: String,
    pub(super) text: &'a str,
    pub(super) user_display_text: &'a str,
    pub(super) submission: Option<u128>,
    pub(super) output_submission: Option<u128>,
    pub(super) reply_to_object_id: Option<&'a str>,
    pub(super) turn_id: &'a str,
    pub(super) prompt_source: &'a MessageSource,
    pub(super) is_router_announcement: bool,
    pub(super) is_internal_event_turn: bool,
    pub(super) skip_push_user_line: bool,
    pub(super) skip_contract_evolve: bool,
    pub(super) preserve_tool_approval: bool,
    pub(super) force_reconfirm_tools: std::collections::BTreeSet<String>,
    pub(super) turn_dispatch_receipt_id: &'a Option<String>,
    pub(super) turn_attribution: &'a flowy_agent_core::SubmissionAttribution,
    pub(super) effective_submission: &'a Option<PromptSubmission>,
    pub(super) skills: &'a crate::skill_tools::SkillSnapshot,
    pub(super) active_skills: Vec<flowy_skills::SkillId>,
    pub(super) active_skill_ids: Vec<String>,
    pub(super) inherited_skills: Vec<flowy_agent_core::SkillInvocationRef>,
    pub(super) authorized_attachments: AuthorizedReadAttachments,
    pub(super) pre_resolved_contract: Option<crate::verify::BriefContract>,
    pub(super) claim_expected_deliverables:
        &'a [flowy_agent_core::RequiredDeliverable],
    pub(super) effective_write_paths: &'a [String],
    pub(super) effective_dep_ctx:
        &'a Option<crate::handle::work::DependencyContext>,
    pub(super) pre_staged: Option<PreStagedWorkerProviders>,
    pub(super) pool_task_id: String,
    pub(super) workspace_lock_scope:
        &'a crate::handle::workspace_lock::WorkspaceLockScope,
    /// The already verified submission-time `TurnScope` from admission. This is
    /// the single source of truth for outbound context, tools and plan roots.
    pub(super) confirmed_turn_scope: Option<&'a flowy_agent_core::TurnScope>,
    pub(super) reserved_slot: Option<crate::handle::work::WorkSlotLease>,
    pub(super) pending_claim: &'a mut Option<AcceptedClaim>,
    pub(super) prepared_attachments:
        &'a mut Option<crate::session_attachments::PreparedAttachmentPromotion>,
}

pub(super) struct BuiltRunConfig {
    pub(super) write_fence: flowy_agent_core::tools::WriteFence,
    pub(super) run_config: EngineConfig,
    pub(super) dependency_staging_output: Option<PathBuf>,
    pub(super) staged_intents_for_turn:
        Option<crate::publish_tool::StagedIntentLog>,
    pub(super) recorded_router_context_key: Option<String>,
    pub(super) work_slot_lease: Option<crate::handle::work::WorkSlotLease>,
    pub(super) direct_business_write:
        Option<flowy_agent_store::ScopedBusinessWrite>,
}

pub(super) enum RunConfigOutcome {
    Ready(Box<BuiltRunConfig>),
    ParkedDisambiguation(String),
}

fn worker_scope(
    worker: &SessionRecord,
) -> Result<flowy_agent_store::RouterTaskScope, &'static str> {
    let changed = "notice.target_changed_reselect";
    if worker.role != SessionRole::Worker || worker.archived {
        return Err(changed);
    }
    Ok(flowy_agent_store::RouterTaskScope {
        root_session_id: worker.root_session_id.clone().ok_or(changed)?,
        scope_key: router::space_state::canonical_context_scope_key(
            &worker.origin,
            worker.workspace.as_ref().map(|w| w.root.as_path()),
        )
        .ok_or(changed)?,
    })
}

fn pending_effects_allow_worker_slot_claim(
    receipt: &flowy_agent_core::AcceptedMessage,
) -> bool {
    if receipt.pending_effects.is_empty() {
        return true;
    }
    let Some(last_attempt_id) = receipt
        .last_attempt_id
        .as_deref()
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    receipt.pending_effects.iter().all(|effect| {
        effect.isolated_staging
            && effect.attempt_id == last_attempt_id
            && !effect.outcome_unobserved()
    }) && matches!(
        flowy_agent_core::evaluate_retry_safety(
            receipt.last_error.as_deref(),
            None,
            &receipt.pending_effects,
            None,
        ),
        flowy_agent_core::RetrySafetyDecision::SafeRetry
    )
}

impl AgentRuntime {
    pub(in crate::handle) fn claim_worker_slot(
        &self,
        receipt: &flowy_agent_core::AcceptedMessage,
        worker: &str,
        submission_id: &str,
    ) -> Result<
        (
            crate::handle::work::WorkSlotLease,
            flowy_agent_store::IntakeRecord,
        ),
        &'static str,
    > {
        self.claim_worker_slot_inner(receipt, worker, submission_id, None)
    }

    fn claim_assignment_slot_locked(
        &self,
        receipt: &flowy_agent_core::AcceptedMessage,
        worker: &str,
        submission_id: &str,
        attempt_id: &str,
    ) -> Result<
        (
            crate::handle::work::WorkSlotLease,
            flowy_agent_store::IntakeRecord,
        ),
        &'static str,
    > {
        let changed = "notice.target_changed_reselect";
        if !receipt.is_assignment()
            || receipt.last_attempt_id.as_deref() != Some(attempt_id)
            || receipt.submission_id.as_deref() != Some(submission_id)
            || !receipt.pending_effects.is_empty()
            || receipt.lease.as_ref().is_none_or(|lease| {
                lease.attempt_id != attempt_id
                    || lease.expires_at_ms <= crate::handle::now_ms()
            })
        {
            return Err(changed);
        }
        self.claim_worker_slot_inner(
            receipt,
            worker,
            submission_id,
            Some(attempt_id),
        )
    }

    fn claim_worker_slot_inner(
        &self,
        receipt: &flowy_agent_core::AcceptedMessage,
        worker: &str,
        submission_id: &str,
        explicit_attempt_id: Option<&str>,
    ) -> Result<
        (
            crate::handle::work::WorkSlotLease,
            flowy_agent_store::IntakeRecord,
        ),
        &'static str,
    > {
        let changed = "notice.target_changed_reselect";
        let engine = lock(&self.engine)
            .clone()
            .ok_or("notice.session_storage_failed")?;
        let record = engine.session(worker).ok_or(changed)?;
        let scope = worker_scope(&record)?;
        if receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
            != Some(worker)
            || receipt.router_session_id.as_ref()
                != Some(&scope.root_session_id)
            || receipt.dead
            || receipt.cancelled
            || receipt.completed_at_ms.is_some()
            || receipt.needs_verification
            || receipt.quarantined
            || receipt.failure_class
                == Some(flowy_agent_core::FailureClass::Deterministic)
            || !pending_effects_allow_worker_slot_claim(receipt)
        {
            return Err(changed);
        }
        crate::handle::queue::ensure_work_effects_settled(
            &self.state.root,
            worker,
        )?;
        let plan = receipt
            .is_assignment()
            .then(|| self.receipt_plan(receipt))
            .transpose()?;
        if let Some(ref plan) = plan {
            if plan.scope != scope
                || plan.row.phase != flowy_agent_store::AssignmentPhase::Bound
                || !plan.row.ready
            {
                return Err(changed);
            }
            plan.check_inputs(&self.state, &engine)?;
        }
        let mut lease = self
            .state
            .work_pool
            .claim_slot_for_task(
                &receipt.id,
                worker,
                Some(&self.resolve_session_cwd(worker, &record)),
                record.access_mode != WorkAccessMode::ReadOnly,
                self.max_concurrent_works(),
            )?
            .ok_or("notice.agent_busy")?;
        let lease_ms =
            self.state.accepted_lease_ms.load(Ordering::Acquire).max(50);
        let row = match (plan.as_ref(), explicit_attempt_id) {
            (Some(plan), Some(attempt_id)) => lease.claim_assignment_work(
                &scope,
                worker,
                submission_id,
                &plan.row,
                attempt_id,
                lease_ms,
            )?,
            (plan, None) => lease.claim_work(
                &scope,
                worker,
                submission_id,
                plan.map(|p| &p.row),
                lease_ms,
            )?,
            (None, Some(_)) => return Err(changed),
        };
        if plan.is_none()
            && receipt
                .expected_task_version
                .is_some_and(|v| u64::from(v.max(1)) != row.goal_rev)
        {
            return Err(changed);
        }
        Ok((lease, row))
    }

    pub(in crate::handle) fn resolve_session_cwd(
        &self,
        session_id: &str,
        record: &SessionRecord,
    ) -> PathBuf {
        let workspace = lock(&self.state.live)
            .get(session_id)
            .and_then(|session| session.workspace.clone());
        record.workspace.as_ref().map_or_else(
            || session_working_directory(&self.state.root, workspace.as_ref()),
            |workspace| workspace.root.clone(),
        )
    }

    /// Collect Worker `ToolProvider::register_tools()` and prompt hints
    /// BEFORE acquiring `self.state.dispatch` so slow extension providers
    /// cannot stall concurrent `Router` submissions.
    pub(in crate::handle) fn pre_stage_worker_providers(
        &self,
        explicit_session_id: Option<&str>,
    ) -> Option<PreStagedWorkerProviders> {
        self.pre_stage_worker_providers_with_skills(
            explicit_session_id,
            Vec::new(),
        )
    }

    pub(in crate::handle) fn admitted_skills(
        &self,
        pre_staged: Option<&PreStagedWorkerProviders>,
    ) -> Result<crate::skill_tools::SkillSnapshot, &'static str> {
        let current = self.skill_catalog();
        // A provider can block outside dispatch while the catalog changes.
        // Retry rather than repeating external callbacks under dispatch.
        if let Some(pre) = pre_staged
            && !crate::skill_tools::same_mounted_scripts(
                &pre.skills,
                &current,
                &pre.active_skill_ids,
            )
        {
            return Err("notice.agent_busy");
        }
        Ok(current)
    }

    pub(in crate::handle) fn pre_stage_worker_providers_with_skills(
        &self,
        explicit_session_id: Option<&str>,
        active_skill_ids: Vec<String>,
    ) -> Option<PreStagedWorkerProviders> {
        let target_id = match explicit_session_id {
            Some(id) => id.to_owned(),
            None => lock(&self.state.active).clone()?,
        };
        let engine = lock(&self.engine).clone()?;
        let core_session = engine.session(&target_id)?;
        if core_session.role == SessionRole::Router
            || core_session.access_mode == WorkAccessMode::ReadOnly
        {
            return None;
        }
        self.validate_session_workspace_by_record(&target_id, &core_session)
            .ok()?;
        let cwd = self.resolve_session_cwd(&target_id, &core_session);
        let cwd_key = normalize_cwd_key(&cwd);
        let skills = self.skill_catalog();
        let providers = self.turn_providers(&skills);
        let provider_signatures: Vec<(String, u64)> = providers
            .iter()
            .map(|entry| {
                (entry.provider.id().trim().to_owned(), entry.registration_id)
            })
            .collect();
        let ctx = ToolProviderContext {
            session_id: &target_id,
            cwd: &cwd,
            origin: &core_session.origin,
            access_mode: core_session.access_mode,
            active_skill_ids: &active_skill_ids,
        };
        let staged = stage_tool_providers(&providers, &ctx);
        Some(PreStagedWorkerProviders {
            skills,
            session_id: target_id,
            cwd_key,
            origin: core_session.origin,
            access_mode: core_session.access_mode,
            active_skill_ids,
            provider_signatures,
            staged,
        })
    }

    pub(super) fn build_turn_run_config(
        self: &Arc<Self>,
        input: RunConfigBuildInput<'_>,
    ) -> Result<RunConfigOutcome, &'static str> {
        let delegate = read_delegate::prepare(self, &input);
        let RunConfigBuildInput {
            engine,
            config,
            id,
            core_session,
            cwd,
            cwd_key,
            text,
            user_display_text,
            submission,
            output_submission,
            reply_to_object_id,
            turn_id,
            prompt_source,
            is_router_announcement,
            is_internal_event_turn,
            skip_push_user_line,
            skip_contract_evolve,
            preserve_tool_approval,
            force_reconfirm_tools,
            turn_dispatch_receipt_id,
            turn_attribution,
            effective_submission,
            skills,
            active_skills,
            active_skill_ids,
            inherited_skills,
            authorized_attachments,
            pre_resolved_contract,
            claim_expected_deliverables,
            effective_write_paths,
            effective_dep_ctx,
            mut pre_staged,
            pool_task_id,
            workspace_lock_scope,
            confirmed_turn_scope,
            pending_claim,
            reserved_slot,
            prepared_attachments,
        } = input;
        let state = &self.state;
        let write_permit = Arc::clone(&authorized_attachments.write_permit);
        let mut run_config = engine_config(config, &cwd, &state.root);
        let write_fence = flowy_agent_core::tools::WriteFence::default();
        if core_session.role != SessionRole::Worker {
            run_config.folded_through_user_message_id =
                router::space_state::resolve_outbound_fold_boundary(
                    &state.root,
                    &id,
                )
                .map_err(|_| {
                    state.report_storage_error();
                    "notice.session_storage_failed"
                })?;
        }
        let mut dependency_staging_output = None;
        let mut staged_intents_for_turn: Option<
            crate::publish_tool::StagedIntentLog,
        > = None;
        let mut recorded_router_context_key: Option<String> = None;
        let mut work_slot_lease = reserved_slot;
        let mut verified_direct_scope: Option<
            flowy_agent_store::RouterTaskScope,
        > = None;
        if core_session.role == SessionRole::Worker {
            if pending_claim.is_none() {
                if work_slot_lease.is_some() {
                    return Err("notice.target_changed_reselect");
                }
                let scope = card_resume_scope::resolve_direct_worker_scope(
                    self,
                    card_resume_scope::DirectWorkerScopeInput {
                        engine,
                        worker: core_session,
                        cwd: &cwd,
                        cwd_key: &cwd_key,
                        prompt_source,
                        turn_dispatch_receipt_id: turn_dispatch_receipt_id
                            .as_deref(),
                        turn_attribution,
                        pre_resolved_contract: pre_resolved_contract.as_ref(),
                    },
                )?;
                let mut lease = state
                    .work_pool
                    .claim_slot_for_task(
                        &pool_task_id,
                        &id,
                        Some(&cwd),
                        core_session.access_mode != WorkAccessMode::ReadOnly,
                        self.max_concurrent_works(),
                    )?
                    .ok_or("notice.agent_busy")?;
                let revision = compute_worker_fallback_revision(
                    core_session,
                    None,
                    matches!(prompt_source, MessageSource::CardResume)
                        || pre_resolved_contract.is_some(),
                    skip_contract_evolve,
                );
                let body = serde_json::json!({"kind":"direct_worker","worker_id":id,"submission":submission.map(|s|format!("submission-{s:032x}")),"receipt_id":turn_dispatch_receipt_id,"text":text}).to_string();
                state
                    .work_pool
                    .accept_verified_direct_worker_payload(
                        &pool_task_id,
                        core_session,
                        &scope,
                        u64::from(revision),
                        body,
                    )
                    .map_err(|err| {
                        if matches!(
                            err,
                            flowy_agent_store::StoreError::RouterTaskConflict
                        ) {
                            "notice.target_changed_reselect"
                        } else {
                            "notice.session_storage_failed"
                        }
                    })?;
                lease.claim_work(
                    &scope,
                    &id,
                    &pool_task_id,
                    None,
                    state.accepted_lease_ms.load(Ordering::Acquire).max(50),
                )?;
                verified_direct_scope = Some(scope);
                work_slot_lease = Some(lease);
            } else if work_slot_lease.is_none()
                && let Some(claim) = pending_claim.as_ref()
                && claim.receipt_id.starts_with("assignment-accepted-")
            {
                let receipt =
                    flowy_agent_core::AcceptanceQueue::new(state.root.clone())
                        .get(&claim.receipt_id)
                        .map_err(|_| "notice.session_storage_failed")?
                        .ok_or("notice.target_changed_reselect")?;
                let (lease, _) = self.claim_assignment_slot_locked(
                    &receipt,
                    &id,
                    &claim.submission_id,
                    &claim.attempt_id,
                )?;
                work_slot_lease = Some(lease);
            }
            if !work_slot_lease.as_ref().is_some_and(|lease| {
                verified_direct_scope.as_ref().map_or_else(
                    || {
                        lease.matches_worker(
                            core_session,
                            pending_claim.as_ref(),
                        )
                    },
                    |scope| {
                        lease.matches_worker_in_scope(
                            core_session,
                            scope,
                            pending_claim.as_ref(),
                        )
                    },
                )
            }) {
                return Err("notice.target_changed_reselect");
            }
        } else if work_slot_lease.is_some() {
            return Err("notice.target_changed_reselect");
        }
        let mut direct_business_write: Option<
            flowy_agent_store::ScopedBusinessWrite,
        > = None;
        let mut worker_prompt_mode: Option<WorkerPromptMode> = None;
        if core_session.role == SessionRole::Router {
            let submission_key =
                submission.map(|sub| format!("submission-{sub:032x}"));
            let recovered_turn_scope = if let Some(scope) = confirmed_turn_scope
            {
                Some(scope.clone())
            } else {
                router::space_state::recover_card_resume_turn_scope(
                    &state.root,
                    core_session,
                    turn_attribution.origin_message_id.as_deref(),
                )
                .ok()
                .flatten()
            };
            let (turn_scope, turn_workspace_root) =
                if let Some(scope) = recovered_turn_scope.as_ref() {
                    let workspace_root = match scope.origin {
                        flowy_agent_core::SessionOrigin::Home => None,
                        _ => scope.workspace.as_ref().map(|ws| ws.root.clone()),
                    };
                    (
                        router::space_state::outbound_scope_for_origin(
                            &scope.origin,
                            workspace_root.as_deref(),
                        ),
                        workspace_root,
                    )
                } else {
                    router::space_state::resolve_router_turn_scope(
                        &router::space_state::RouterTurnScopeQuery {
                            store_root: &state.root,
                            core_session,
                            submission_id: submission_key.as_deref(),
                            origin_message_id: turn_attribution
                                .origin_message_id
                                .as_deref(),
                        },
                    )
                };
            run_config.outbound_context_scope = Some(turn_scope.clone());
            // Router keeps thinking on, capped at low effort to bound latency.
            run_config.route.thinking = Some(ThinkingLevel::Low);
            let dispatch_turn_scope = recovered_turn_scope.or_else(
                || match &turn_scope {
                    flowy_agent_core::OutboundContextScope::Scoped(key) if key == "home" => {
                        Some(flowy_agent_core::TurnScope::home())
                    }
                    flowy_agent_core::OutboundContextScope::Scoped(_)
                    | flowy_agent_core::OutboundContextScope::UnknownFailClosed => None,
                },
            );
            let inspect_scope = router::collect_router_inspect_scope(
                turn_scope.clone(),
                turn_workspace_root,
                dispatch_turn_scope.clone(),
                authorized_attachments,
                effective_submission.as_ref(),
            );
            run_config.registry = router::router_tool_registry_for_scope(
                Arc::downgrade(self),
                id.clone(),
                is_router_announcement,
                submission_key.filter(|_| {
                    !is_internal_event_turn
                        && matches!(prompt_source, MessageSource::User)
                        && confirmed_turn_scope.is_some()
                }),
                inspect_scope,
            );
            run_config.pre_tool_hook = Some(if is_router_announcement {
                router::build_announcement_pre_tool_hook()
            } else {
                router::build_router_pre_tool_hook(
                    Arc::downgrade(self),
                    id.clone(),
                    submission.map(|s| format!("submission-{s:032x}")),
                    turn_attribution.origin_message_id.clone(),
                    dispatch_turn_scope,
                )
            });
            run_config.system = router::build_router_system_prompt(
                self,
                &id,
                is_router_announcement,
            );
            let router_turn_context = RouterTurnSubmissionContext {
                inherited_skills,
                context_references: effective_submission
                    .as_ref()
                    .map_or_default(|sub| sub.references.clone()),
                authorized_attachments: effective_submission
                    .as_ref()
                    .map_or_default(|sub| sub.attachments.clone()),
            };
            run_config.dynamic_context_tail =
                router::build_router_dynamic_context_tail(
                    self,
                    &id,
                    is_router_announcement,
                    &router_turn_context,
                    Some(&turn_scope),
                );
            if !is_internal_event_turn
                && !router_turn_context.is_empty()
                && let Some(sub) = submission
            {
                let sub_key = format!("submission-{sub:032x}");
                state.record_router_turn_submission(
                    &id,
                    &sub_key,
                    router_turn_context,
                );
                recorded_router_context_key = Some(sub_key);
            }
        } else if core_session.access_mode == WorkAccessMode::ReadOnly {
            run_config.registry = read_only_tool_registry_with_attachments(
                &cwd,
                skills,
                active_skills,
                authorized_attachments,
            );
            #[cfg(all(windows, target_arch = "x86_64"))]
            let python = state
                .managed
                .get()
                .filter(|_| {
                    crate::skill_tools::excel_preflight_enabled(
                        skills,
                        &active_skill_ids,
                    )
                })
                .and_then(|service| service.subscribe().borrow().paths())
                .map(|paths| paths.python);
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            let python = None;
            crate::office::registry::inspection(
                &run_config.registry,
                crate::office::OfficeAccess::resolve(core_session),
                python,
            );
            register_builtin_web_tools(state, &run_config.registry, &id);
            run_config.pre_tool_hook = None;
            worker_prompt_mode = Some(WorkerPromptMode::ReadOnlyInspect);
        } else {
            let scoped_target_lock = core_session.scoped_target_lock.clone();
            let revision_scope =
                crate::handle::work::revision_targets::WriteScope::for_receipt(
                    core_session,
                    &cwd,
                    output_submission,
                    pending_claim.as_ref().map_or_else(
                        || Some(core_session.current_task_version()),
                        |claim| claim.expected_task_version,
                    ),
                    effective_write_paths,
                );
            if let Some(ref target_lock) = scoped_target_lock {
                crate::handle::target_scope::revalidate_target_lock(
                    target_lock,
                )?;
            }
            let has_bound_workspace = core_session.workspace.is_some()
                || lock(&state.live)
                    .get(&id)
                    .is_some_and(|session| session.workspace.is_some());
            let map_capability_err = |err: &'static str| {
                map_capability_workspace_err(
                    &core_session.origin,
                    has_bound_workspace,
                    err,
                )
            };
            let live_runtime_store = match state.work_pool.runtime_store() {
                Ok(rt_store) => rt_store,
                Err(err) => {
                    state.report_storage_error();
                    return Err(err);
                }
            };
            let bypass_state = Arc::clone(state);
            let bypass_sid = id.clone();
            let irreversible_bypass: crate::handle::work::IrreversibleBypassCheck =
                Arc::new(move |target_key: &str| {
                    bypass_state
                        .approvals
                        .consume_irreversible_write_bypass(&bypass_sid, target_key)
                });
            let write_root = if let Some(lease) = work_slot_lease.as_ref() {
                let business_write =
                    lease.business_write().ok_or_else(|| {
                        map_capability_err("project.folder_unavailable")
                    })?;
                let ws_root = business_write.workspace_root().to_path_buf();
                let mut guarded_write =
                    crate::handle::work::build_permitted_write_hook(
                        Arc::clone(&live_runtime_store),
                        pool_task_id.clone(),
                        ws_root.clone(),
                        Some(irreversible_bypass),
                        Arc::clone(&write_permit),
                    );
                if let Some(scope) = revision_scope.as_ref() {
                    guarded_write = scope.restrict(guarded_write);
                }
                let active = lease.attempt_guard()?;
                let guarded_write: flowy_agent_core::tools::GuardedWriteHook =
                    Arc::new(move |target| {
                        if !active() {
                            return Err("notice.target_changed_reselect".into());
                        }
                        guarded_write(target)
                    });
                let guarded_write = write_fence.guard(Some(guarded_write));
                #[cfg(test)]
                let observer = lock(&state.write_hook_observer).clone();
                #[cfg(test)]
                let guarded_write = match observer {
                    Some(observe) => observe(guarded_write),
                    None => guarded_write,
                };
                run_config.registry = scoped_write_tool_registry(
                    business_write,
                    &state.root,
                    skills,
                    Arc::clone(&self.skills.catalog),
                    active_skills,
                    authorized_attachments,
                    Some(guarded_write),
                );
                if normalize_cwd_key(&ws_root) != cwd_key {
                    return Err("notice.target_changed_reselect");
                }
                ws_root
            } else {
                let cap = crate::handle::work::issue_task_business_write(
                    &pool_task_id,
                    cwd.clone(),
                )
                .map_err(map_capability_err)?;
                let ws_root = cap.workspace_root().to_path_buf();
                let guarded_write =
                    Some(crate::handle::work::build_permitted_write_hook(
                        Arc::clone(&live_runtime_store),
                        pool_task_id.clone(),
                        ws_root.clone(),
                        Some(irreversible_bypass),
                        Arc::clone(&write_permit),
                    ));
                run_config.registry = scoped_write_tool_registry(
                    &cap,
                    &state.root,
                    skills,
                    Arc::clone(&self.skills.catalog),
                    active_skills,
                    authorized_attachments,
                    Some(write_fence.guard(guarded_write)),
                );
                direct_business_write = Some(cap);
                ws_root
            };
            #[cfg(all(windows, target_arch = "x86_64"))]
            if scoped_target_lock.is_none()
                && let Some(service) = state.managed.get()
            {
                run_config
                    .registry
                    .register(crate::managed_shell::definition(
                        &write_root,
                        &state.root,
                        service,
                    ));
            }
            if let Ok(tid) = flowy_agent_store::TaskId::new(&pool_task_id) {
                let rt_store = Arc::clone(&live_runtime_store);
                run_config.committed_wal_seq = Some(Arc::new(move || {
                    rt_store
                        .latest_committed_wal_seq(&tid)
                        .map_or(0, flowy_agent_store::WalSeq::as_u64)
                }));
            }
            let bound_verify_store = {
                let state_for_verify = Arc::clone(state);
                let sid_for_verify = id.clone();
                let ws_for_verify = write_root.clone();
                Some(crate::verify::BoundVerifyStore {
                    runtime_store: Arc::clone(&live_runtime_store),
                    task_id: pool_task_id,
                    report_root: write_root,
                    on_persisted: Some(Arc::new(
                        move |record, artifact_path| {
                            lock(&state_for_verify.latest_verify_refs).insert(
                                sid_for_verify.clone(),
                                crate::handle::work::LatestVerifyRef {
                                    run_id: record.run_id,
                                    task_id: record.task_id,
                                    workspace_root: ws_for_verify.clone(),
                                    artifact_path,
                                },
                            );
                            state_for_verify.stream_changed(&sid_for_verify);
                        },
                    )),
                })
            };
            if scoped_target_lock.is_some() {
                run_config.registry.unregister("powershell");
                run_config.registry.unregister("bash");
                run_config.registry.unregister("web_search");
                run_config.registry.unregister("web_fetch");
            } else {
                register_builtin_web_tools(state, &run_config.registry, &id);
            }
            let has_pre_resolved_contract = pre_resolved_contract.is_some();
            let home_delivery = match self.configure_write_verify_and_delivery(
                WriteVerifyConfigInput {
                    engine,
                    config,
                    id: &id,
                    core_session,
                    cwd: &cwd,
                    text,
                    user_display_text,
                    submission: output_submission,
                    reply_to_object_id,
                    turn_id,
                    prompt_source,
                    skip_push_user_line,
                    skip_contract_evolve,
                    turn_dispatch_receipt_id,
                    turn_attribution,
                    effective_submission,
                    pre_resolved_contract,
                    claim_expected_deliverables,
                    effective_dep_ctx,
                    bound_verify_store,
                    run_config: &mut run_config,
                    dependency_staging_output: &mut dependency_staging_output,
                    staged_intents_for_turn: &mut staged_intents_for_turn,
                    pending_claim,
                    prepared_attachments,
                    work_slot_lease: &mut work_slot_lease,
                    direct_business_write: &mut direct_business_write,
                },
            )? {
                WriteVerifyConfigOutcome::ParkedDisambiguation(parked) => {
                    return Ok(RunConfigOutcome::ParkedDisambiguation(parked));
                }
                WriteVerifyConfigOutcome::Ready { home_delivery } => {
                    home_delivery
                }
            };
            worker_prompt_mode = Some(if scoped_target_lock.is_some() {
                WorkerPromptMode::ScopedSingleFile
            } else if home_delivery {
                WorkerPromptMode::HomeDelivery
            } else {
                WorkerPromptMode::ProjectWorkspace
            });
            let providers = if scoped_target_lock.is_some() {
                Vec::new()
            } else {
                self.turn_providers(skills)
            };
            if scoped_target_lock.is_none()
                && pre_staged.as_ref().is_some_and(|pre| {
                    !pre.matches(
                        &id,
                        &cwd_key,
                        &core_session.origin,
                        core_session.access_mode,
                        &active_skill_ids,
                        &providers,
                    )
                })
            {
                let provider_ctx = ToolProviderContext {
                    session_id: &id,
                    cwd: &cwd,
                    origin: &core_session.origin,
                    access_mode: core_session.access_mode,
                    active_skill_ids: &active_skill_ids,
                };
                let staged = stage_tool_providers(&providers, &provider_ctx);
                pre_staged = Some(PreStagedWorkerProviders {
                    skills: Arc::clone(skills),
                    session_id: id.clone(),
                    cwd_key: cwd_key.clone(),
                    origin: core_session.origin.clone(),
                    access_mode: core_session.access_mode,
                    active_skill_ids: active_skill_ids.clone(),
                    provider_signatures: providers
                        .iter()
                        .map(|entry| {
                            (
                                entry.provider.id().trim().to_owned(),
                                entry.registration_id,
                            )
                        })
                        .collect(),
                    staged,
                });
            }
            let mounted = if scoped_target_lock.is_some() {
                crate::handle::guards::MountedProviders::default()
            } else if let Some(pre) = pre_staged.as_ref().filter(|pre| {
                pre.matches(
                    &id,
                    &cwd_key,
                    &core_session.origin,
                    core_session.access_mode,
                    &active_skill_ids,
                    &providers,
                )
            }) {
                merge_staged_providers(&run_config.registry, &pre.staged)
            } else {
                let provider_ctx = ToolProviderContext {
                    session_id: &id,
                    cwd: &cwd,
                    origin: &core_session.origin,
                    access_mode: core_session.access_mode,
                    active_skill_ids: &active_skill_ids,
                };
                mount_tool_providers(
                    &run_config.registry,
                    &providers,
                    &provider_ctx,
                )
            };
            if !mounted.hints.is_empty() {
                let mut block = String::from("[ProviderCapabilities]");
                for hint in &mounted.hints {
                    block.push_str("\n- ");
                    block.push_str(hint);
                }
                append_dynamic_tail(
                    &mut run_config.dynamic_context_tail,
                    &block,
                );
            }
            if preserve_tool_approval {
                run_config.pre_activated_tools = state
                    .approvals
                    .retain_verified_grants_and_preactivate(&id, |grant| {
                        match &grant.provider_binding {
                            None => true,
                            Some(binding) => {
                                binding.cwd_key == cwd_key
                                    && mounted
                                        .provenance
                                        .get(&grant.tool_name)
                                        .is_some_and(|prov| {
                                            prov.provider_id
                                                == binding.provider_id
                                                && prov.registration_id
                                                    == binding.registration_id
                                                && prov.tool_fingerprint
                                                    == binding.tool_fingerprint
                                        })
                            }
                        }
                    });
            }
            if let Some(ref target_lock) = scoped_target_lock {
                run_config.registry.add_guard(
                    crate::handle::target_scope::build_scoped_target_guard(
                        target_lock.clone(),
                    ),
                );
                let target_block = format!(
                    "[ConfirmedSingleFileTarget]\nStrictly locked workspace target: `{}` inside `{}`. Only read/edit tools (`read_file`, `glob`, `grep`, `edit_file`, `write_file`) targeting `{}` are permitted; shell commands and edits to any sibling or other files are blocked by the host. If the request requires shell execution or editing additional files, stop immediately without modifying anything else. Tell the user in their language why a broader scope is needed and ask them to confirm it. Keep internal error codes and localization keys out of the reply.",
                    target_lock.rel_path,
                    target_lock.workspace_root.display(),
                    target_lock.rel_path,
                );
                append_dynamic_tail(
                    &mut run_config.dynamic_context_tail,
                    &target_block,
                );
            }
            let fallback_worker_ver = (core_session.role
                == SessionRole::Worker
                && run_config.work_contract.is_none())
            .then(|| {
                compute_worker_fallback_revision(
                    core_session,
                    pending_claim
                        .as_ref()
                        .and_then(|claim| claim.expected_task_version),
                    matches!(prompt_source, MessageSource::CardResume)
                        || has_pre_resolved_contract,
                    skip_contract_evolve,
                )
            });
            let pinned_task_version = pending_claim
                .as_ref()
                .and_then(|claim| claim.expected_task_version)
                .or_else(|| {
                    run_config
                        .work_contract
                        .as_ref()
                        .filter(|wc| wc.revision > 0)
                        .map(|wc| {
                            wc.revision.max(core_session.current_task_version())
                        })
                })
                .or(fallback_worker_ver)
                .or_else(|| {
                    let current = core_session.current_task_version();
                    (current > 0).then_some(current)
                })
                .filter(|&version| version > 0);
            let automation = core_session
                .root_session_id
                .as_deref()
                .is_some_and(|root| Self::is_run_worker(engine, root, &id));
            run_config.pre_tool_hook = Some(crate::skill_tools::guard_vision(
                config.effective_supports_vision(),
                build_reviewed_hook(
                    PreToolHookSpec {
                        session_id: id,
                        submission_id: submission
                            .map(|s| format!("submission-{s:032x}")),
                        claim: pending_claim.as_ref().map(|claim| {
                            (claim.receipt_id.clone(), claim.attempt_id.clone())
                        }),
                        expected_task_version: pinned_task_version,
                        dependency_context: effective_dep_ctx.clone(),
                        staging_output: dependency_staging_output.clone(),
                        cwd,
                        origin: core_session.origin.clone(),
                        active_skill_ids,
                        state: Arc::clone(state),
                        registry: run_config.registry.clone(),
                        providers,
                        mounted_provenance: mounted.provenance,
                        process_nonce: self.process_nonce.clone(),
                        force_reconfirm_tools,
                        allowed_write_targets: if scoped_target_lock.is_some() {
                            None
                        } else {
                            workspace_lock_scope.target_files().cloned()
                        },
                        has_scoped_target_lock: scoped_target_lock.is_some(),
                    },
                    automation,
                    Some(Arc::downgrade(self)),
                    write_permit,
                    staged_intents_for_turn.clone(),
                    crate::handle::guardian::Reviewer::for_turn(
                        state,
                        engine,
                        turn_attribution,
                        &run_config.route,
                        config.api_key.as_deref(),
                    ),
                ),
            ));
            if let Some(scope) = revision_scope
                && let Some(review) = run_config.pre_tool_hook.take()
            {
                // Deny forbidden writes before the approval policy can offer
                // to expand the scope or consume a previously issued grant.
                run_config.registry.add_guard(scope.clone().tool_guard());
                run_config.pre_tool_hook =
                    Some(Arc::new(move |call_id, name, args| {
                        if let Some(reason) = scope.check(name, args) {
                            return flowy_agent_core::PreToolDecision::Deny {
                                reason,
                            };
                        }
                        review(call_id, name, args)
                    }));
            }
        }
        if core_session.role == SessionRole::Worker
            && let Some(dep_ctx) = effective_dep_ctx.as_ref()
        {
            append_dynamic_tail(
                &mut run_config.dynamic_context_tail,
                &dep_ctx.prompt_block(),
            );
        }
        if core_session.scoped_target_lock.is_none()
            && let Some((service, conversation, context_scope)) =
                self.automation_tools_for(core_session)
        {
            crate::automation_tools::register(
                &run_config.registry,
                &service,
                &conversation,
                &context_scope,
            );
        }
        if let Some(mode) = worker_prompt_mode {
            if let Some(tool) = delegate
                && matches!(
                    mode,
                    WorkerPromptMode::ProjectWorkspace
                        | WorkerPromptMode::ReadOnlyInspect
                )
                && run_config.registry.get("read_file").is_some_and(|reader| {
                    reader.is_read_only()
                        && matches!(
                            reader.source(),
                            flowy_agent_core::ToolSource::Builtin
                        )
                })
                && run_config.registry.get(&tool.name).is_none()
            {
                run_config.registry.register(tool);
            }
            let advertised_tools: BTreeSet<String> = run_config
                .registry
                .definitions()
                .into_iter()
                .map(|def| def.name.clone())
                .collect();
            run_config.system = build_worker_system_prompt(&WorkerPromptSpec {
                mode,
                advertised_tools: &advertised_tools,
                skills,
            });
        }
        if self.creation_enabled.load(Ordering::Acquire) {
            if core_session.role == SessionRole::Router {
                append_dynamic_tail(
                    &mut run_config.dynamic_context_tail,
                    production_dispatch_note(),
                );
            }
            let project_id = core_session.effective_root_session_id();
            if let Some(brief) = flowy_creation_tools::bound_session_brief(
                &flowy_creation_tools::catalog_path(&self.state.root),
                project_id,
            ) {
                append_dynamic_tail(
                    &mut run_config.dynamic_context_tail,
                    &brief,
                );
            }
            let book_root = self.state.root.clone();
            run_config.ledger_seq = Some(Arc::new(move || {
                flowy_creation_tools::production_generation(&book_root)
            }));
        }
        if core_session.role == SessionRole::Worker
            && let Some(goal) = core_session
                .work_contract
                .as_ref()
                .and_then(|contract| contract.goal_capability.as_deref())
                .filter(|goal| !goal.is_empty())
        {
            append_dynamic_tail(
                &mut run_config.dynamic_context_tail,
                &step_goal_note(goal),
            );
        }
        if let Some(lease) = work_slot_lease.as_ref() {
            let active = lease.attempt_guard()?;
            run_config.registry.add_guard(Arc::new(move |_| {
                (!active()).then(|| "notice.target_changed_reselect".to_owned())
            }));
        }
        Ok(RunConfigOutcome::Ready(Box::new(BuiltRunConfig {
            write_fence,
            run_config,
            dependency_staging_output,
            staged_intents_for_turn,
            recorded_router_context_key,
            work_slot_lease,
            direct_business_write,
        })))
    }
}

pub(in crate::handle) fn map_capability_workspace_err(
    origin: &SessionOrigin,
    has_bound_workspace: bool,
    err: &'static str,
) -> &'static str {
    let is_external_workspace = match origin {
        SessionOrigin::Home => false,
        SessionOrigin::Project { .. } => true,
        SessionOrigin::Unknown => has_bound_workspace,
    };
    if !is_external_workspace && err == "project.folder_unavailable" {
        "notice.session_storage_failed"
    } else {
        err
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_worker_fallback_revision,
        pending_effects_allow_worker_slot_claim,
    };
    use crate::config::LlmConfig;
    use crate::handle::{AgentHandle, lock};
    use flowy_agent_core::{
        AcceptanceQueue, AcceptedMessage, DispatchOrigin, EffectOutcome,
        FailureClass, PendingExternalEffect, SessionIndex, SessionOrigin,
        SessionRecord, SessionRole, WorkAccessMode,
    };
    use flowy_agent_store::WorkQueueStatus;
    use std::collections::BTreeMap;

    fn sample_effect(
        attempt_id: &str,
        call_id: &str,
        tool_name: &str,
        isolated_staging: bool,
        outcome: EffectOutcome,
    ) -> PendingExternalEffect {
        PendingExternalEffect {
            attempt_id: attempt_id.to_owned(),
            call_id: call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            target_summary: "outputs/export.txt".to_owned(),
            args_hash: String::new(),
            isolated_staging,
            outcome,
        }
    }

    fn base_worker_receipt() -> AcceptedMessage {
        AcceptedMessage {
            id: "accepted-slot-test".to_owned(),
            assignment_id: None,
            assignment_acknowledged: false,
            session_hint: Some("w-slot".to_owned()),
            text: "export summary".to_owned(),
            created_at_ms: 1_000,
            taken_at_ms: Some(1_010),
            lease: None,
            completed_at_ms: None,
            available_at_ms: Some(1_020),
            attempts: 1,
            dead: false,
            cancelled: false,
            quarantined: false,
            last_attempt_id: Some("att-1".to_owned()),
            target_session_id: Some("w-slot".to_owned()),
            submission_id: Some("sub-1".to_owned()),
            strict_target: true,
            dispatch_request_id: Some("req-slot".to_owned()),
            router_session_id: Some("r-slot".to_owned()),
            origin_message_id: None,
            dispatch_identity: Some("req:req-slot".to_owned()),
            dispatch_fingerprint: None,
            draft_target: None,
            failure_class: None,
            needs_verification: false,
            last_error: None,
            pending_effects: Vec::new(),
            expected_task_version: Some(1),
            dependency: None,
            expected_deliverables: Vec::new(),
            expected_write_paths: Vec::new(),
            submission: None,
        }
    }

    fn seed_home_router_and_worker(root: &std::path::Path) {
        let index = SessionIndex {
            active: Some("r-slot".to_owned()),
            sessions: vec![
                SessionRecord {
                    id: "r-slot".to_owned(),
                    title: "Slot Router".to_owned(),
                    titled: true,
                    updated_at: 500,
                    origin: SessionOrigin::Home,
                    role: SessionRole::Router,
                    ..SessionRecord::default()
                },
                SessionRecord {
                    id: "w-slot".to_owned(),
                    title: "Slot Worker".to_owned(),
                    titled: true,
                    updated_at: 510,
                    origin: SessionOrigin::Home,
                    role: SessionRole::Worker,
                    root_session_id: Some("r-slot".to_owned()),
                    access_mode: WorkAccessMode::ReadWrite,
                    active_task_version: Some(1),
                    ..SessionRecord::default()
                },
            ],
            ..SessionIndex::default()
        };
        let legacy_path = SessionIndex::legacy_history_path(root);
        std::fs::create_dir_all(legacy_path.parent().expect("sessions dir"))
            .expect("create sessions dir");
        std::fs::write(
            &legacy_path,
            serde_json::to_vec(&index).expect("serialize sessions"),
        )
        .expect("write history.json");
    }

    #[test]
    fn worker_fallback_revision_uses_current_task_version_and_honors_pins() {
        let empty = SessionRecord::default();
        assert_eq!(
            compute_worker_fallback_revision(&empty, None, false, false),
            1
        );
        assert_eq!(
            compute_worker_fallback_revision(&empty, None, true, false),
            1
        );
        assert_eq!(
            compute_worker_fallback_revision(&empty, Some(0), false, false),
            1
        );

        let mut session = SessionRecord {
            active_task_version: Some(2),
            submission_revisions: BTreeMap::from([("old-v5".into(), 5)]),
            ..SessionRecord::default()
        };
        assert_eq!(session.current_task_version(), 5);
        assert_eq!(
            compute_worker_fallback_revision(&session, None, false, false),
            6
        );
        assert_eq!(
            compute_worker_fallback_revision(&session, None, true, false),
            5
        );
        assert_eq!(
            compute_worker_fallback_revision(&session, None, false, true),
            5
        );
        assert_eq!(
            compute_worker_fallback_revision(&session, Some(3), false, false),
            3
        );

        session.active_task_version = Some(9);
        assert_eq!(
            compute_worker_fallback_revision(&session, None, false, false),
            10
        );
    }

    #[test]
    fn pending_effects_slot_gate_allows_only_safe_isolated_staging() {
        let clean = base_worker_receipt();
        assert!(pending_effects_allow_worker_slot_claim(&clean));

        let mut staged_applied = base_worker_receipt();
        staged_applied.pending_effects = vec![
            sample_effect(
                "att-1",
                "call-write",
                "write_file",
                true,
                EffectOutcome::Applied,
            ),
            sample_effect(
                "att-1",
                "call-pub",
                "publish_file",
                true,
                EffectOutcome::ConfirmedNotApplied,
            ),
        ];
        assert!(pending_effects_allow_worker_slot_claim(&staged_applied));

        // Real external effects remain blocked regardless of outcome.
        for outcome in [
            EffectOutcome::Applied,
            EffectOutcome::ConfirmedNotApplied,
            EffectOutcome::Unknown,
        ] {
            let mut real_only = base_worker_receipt();
            real_only.pending_effects = vec![sample_effect(
                "att-1",
                "call-real",
                "write_file",
                false,
                outcome,
            )];
            assert!(!pending_effects_allow_worker_slot_claim(&real_only));

            let mut mixed = base_worker_receipt();
            mixed.pending_effects = vec![
                sample_effect(
                    "att-1",
                    "call-stage",
                    "write_file",
                    true,
                    EffectOutcome::Applied,
                ),
                sample_effect(
                    "att-1",
                    "call-real",
                    "write_file",
                    false,
                    outcome,
                ),
            ];
            assert!(!pending_effects_allow_worker_slot_claim(&mixed));
        }

        // Unobserved outcomes (Unknown or empty call_id) remain blocked even in isolated staging.
        let mut staged_unknown = base_worker_receipt();
        staged_unknown.pending_effects = vec![sample_effect(
            "att-1",
            "call-stage",
            "write_file",
            true,
            EffectOutcome::Unknown,
        )];
        assert!(!pending_effects_allow_worker_slot_claim(&staged_unknown));

        let mut staged_mixed_unknown = base_worker_receipt();
        staged_mixed_unknown.pending_effects = vec![
            sample_effect(
                "att-1",
                "call-ok",
                "write_file",
                true,
                EffectOutcome::Applied,
            ),
            sample_effect(
                "att-1",
                "call-unk",
                "publish_file",
                true,
                EffectOutcome::Unknown,
            ),
        ];
        assert!(!pending_effects_allow_worker_slot_claim(
            &staged_mixed_unknown
        ));

        let mut missing_call_id = base_worker_receipt();
        missing_call_id.pending_effects = vec![sample_effect(
            "att-1",
            "",
            "write_file",
            true,
            EffectOutcome::Applied,
        )];
        assert!(!pending_effects_allow_worker_slot_claim(&missing_call_id));

        // Missing or mismatched attempt lineage fails closed.
        let mut no_last_attempt = staged_applied.clone();
        no_last_attempt.last_attempt_id = None;
        assert!(!pending_effects_allow_worker_slot_claim(&no_last_attempt));

        let mut stale_attempt = base_worker_receipt();
        stale_attempt.pending_effects = vec![sample_effect(
            "att-other",
            "call-stage",
            "write_file",
            true,
            EffectOutcome::Applied,
        )];
        assert!(!pending_effects_allow_worker_slot_claim(&stale_attempt));

        // Deterministic stop recorded on receipt fails closed.
        let mut det_err = staged_applied;
        det_err.last_error =
            Some("DELIVERY_UNVERIFIED: NEEDS_VERIFICATION".to_owned());
        assert!(!pending_effects_allow_worker_slot_claim(&det_err));
    }

    #[test]
    fn claim_worker_slot_reclaims_safe_isolated_staging_and_blocks_unsafe_or_frozen()
     {
        let root =
            crate::handle::router_tests::common::temp_dir("claim-slot-staging");
        seed_home_router_and_worker(&root);
        let handle = AgentHandle::with_config(
            root.to_path_buf(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let worker_record = lock(&handle.inner.engine)
            .clone()
            .expect("engine")
            .session("w-slot")
            .expect("worker");
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let now = 1_760_000_000_000_u64;

        let accept_and_enqueue = |req_id: &str, at: u64| {
            let receipt = queue
                .accept_strict_with_origin(
                    "w-slot",
                    "produce export",
                    Some(req_id),
                    DispatchOrigin {
                        router_session_id: Some("r-slot".to_owned()),
                        dispatch_identity: Some(format!("req:{req_id}")),
                        expected_task_version: Some(1),
                        ..DispatchOrigin::default()
                    },
                    at,
                )
                .expect("accept strict worker receipt");
            handle
                .inner
                .state
                .work_pool
                .enqueue_worker(&receipt, &worker_record)
                .expect("enqueue worker intake");
            receipt
        };

        // 1. Positive: safe isolated staging survives release and reclaims slot,
        //    then `queue.take` (`take_locked`) clears prior effects on retry.
        let staged = accept_and_enqueue("req-staged-ok", now);
        let (mut lease1, row1) = handle
            .inner
            .claim_worker_slot(&staged, "w-slot", "sub-1")
            .expect("initial claim");
        let att1 = row1.attempt_id.expect("attempt 1").as_str().to_owned();
        assert!(
            queue
                .take(&staged.id, &att1, now + 1, 60_000)
                .expect("take 1")
                .is_some()
        );
        assert!(
            queue
                .bind(&staged.id, &att1, "w-slot", "sub-1", now + 1)
                .expect("bind 1")
        );
        lease1.bind_execution().expect("bind execution 1");
        lease1.mark_started();
        for (call_id, tool_name) in [
            ("call-stage-write", "write_file"),
            ("call-stage-pub", "publish_file"),
        ] {
            assert!(
                queue
                    .record_effect_dispatched(
                        &staged.id,
                        &att1,
                        sample_effect(
                            &att1,
                            call_id,
                            tool_name,
                            true,
                            EffectOutcome::Unknown,
                        ),
                        now + 2,
                    )
                    .expect("record dispatched")
            );
            assert!(
                queue
                    .record_effect_settled(
                        &staged.id,
                        &att1,
                        call_id,
                        tool_name,
                        EffectOutcome::Applied,
                        now + 3,
                    )
                    .expect("record settled")
            );
        }
        assert!(
            queue
                .release(&staged.id, &att1, now + 4, 0)
                .expect("release after dependency supersede")
        );
        assert!(lease1.settle(WorkQueueStatus::Queued));

        let released = queue
            .get(&staged.id)
            .expect("reload released")
            .expect("present");
        assert_eq!(released.pending_effects.len(), 2);

        // Frozen variants of the exact same safe isolated staging receipt stay blocked.
        for frozen in [
            {
                let mut r = released.clone();
                r.needs_verification = true;
                r
            },
            {
                let mut r = released.clone();
                r.quarantined = true;
                r
            },
            {
                let mut r = released.clone();
                r.dead = true;
                r
            },
            {
                let mut r = released.clone();
                r.cancelled = true;
                r
            },
            {
                let mut r = released.clone();
                r.completed_at_ms = Some(now + 5);
                r
            },
            {
                let mut r = released.clone();
                r.failure_class = Some(FailureClass::Deterministic);
                r
            },
        ] {
            assert_eq!(
                handle
                    .inner
                    .claim_worker_slot(&frozen, "w-slot", "sub-frozen")
                    .err(),
                Some("notice.target_changed_reselect")
            );
        }

        let (mut lease2, row2) = handle
            .inner
            .claim_worker_slot(&released, "w-slot", "sub-2")
            .expect("safe isolated staging must reclaim worker slot");
        let att2 = row2.attempt_id.expect("attempt 2").as_str().to_owned();
        assert_ne!(att2, att1);
        let claimed2 = queue
            .take(&staged.id, &att2, now + 6, 60_000)
            .expect("take 2")
            .expect("claimed 2");
        assert_eq!(claimed2.pending_effects.len(), 0);
        assert_eq!(claimed2.attempts, 2);
        assert!(
            queue
                .bind(&staged.id, &att2, "w-slot", "sub-2", now + 6)
                .expect("bind 2")
        );
        assert!(
            queue
                .complete(&staged.id, &att2, now + 7)
                .expect("complete")
        );
        lease2.bind_execution().expect("bind execution 2");
        lease2.mark_started();
        assert!(lease2.settle(WorkQueueStatus::Completed));

        // 2. Negative: real external effect, mixed effects, and unknown isolated staging
        //    must be rejected without clearing `pending_effects`.
        type EffectSpec = (bool, Option<EffectOutcome>);
        type NegativeRetryCase = (&'static str, Vec<EffectSpec>);
        let cases: [NegativeRetryCase; 3] = [
            ("req-real", vec![(false, Some(EffectOutcome::Applied))]),
            (
                "req-mixed",
                vec![
                    (true, Some(EffectOutcome::Applied)),
                    (false, Some(EffectOutcome::Applied)),
                ],
            ),
            ("req-unknown", vec![(true, None)]),
        ];
        for (idx, (req_id, specs)) in cases.into_iter().enumerate() {
            let t = now + 100 + u64::try_from(idx).expect("idx") * 20;
            let r = accept_and_enqueue(req_id, t);
            let (mut lease, row) = handle
                .inner
                .claim_worker_slot(&r, "w-slot", &format!("sub-init-{idx}"))
                .expect("claim initial negative case");
            let att = row.attempt_id.expect("att").as_str().to_owned();
            assert!(
                queue
                    .take(&r.id, &att, t + 1, 60_000)
                    .expect("take")
                    .is_some()
            );
            lease.bind_execution().expect("bind exec");
            lease.mark_started();
            for (cidx, (isolated, settled)) in specs.into_iter().enumerate() {
                let call_id = format!("call-{idx}-{cidx}");
                assert!(
                    queue
                        .record_effect_dispatched(
                            &r.id,
                            &att,
                            sample_effect(
                                &att,
                                &call_id,
                                "write_file",
                                isolated,
                                EffectOutcome::Unknown,
                            ),
                            t + 2,
                        )
                        .expect("dispatch")
                );
                if let Some(outcome) = settled {
                    assert!(
                        queue
                            .record_effect_settled(
                                &r.id,
                                &att,
                                &call_id,
                                "write_file",
                                outcome,
                                t + 3,
                            )
                            .expect("settle")
                    );
                }
            }
            assert!(queue.release(&r.id, &att, t + 4, 0).expect("release"));
            assert!(lease.settle(WorkQueueStatus::Queued));
            let released_neg =
                queue.get(&r.id).expect("reload").expect("present");
            assert_eq!(
                handle
                    .inner
                    .claim_worker_slot(
                        &released_neg,
                        "w-slot",
                        &format!("sub-retry-{idx}"),
                    )
                    .err(),
                Some("notice.target_changed_reselect")
            );
            let persisted = queue.get(&r.id).expect("recheck").expect("kept");
            assert_eq!(persisted.pending_effects, released_neg.pending_effects);
        }

        // 3. Negative: another dead `needs_verification` receipt freezes the worker
        //    even when the new receipt itself is clean.
        let buried = accept_and_enqueue("req-buried", now + 300);
        assert!(
            queue
                .bury_needs_verification(
                    &buried.id,
                    "unverified external write",
                    now + 301,
                )
                .expect("bury needs verification")
        );
        let after_freeze = accept_and_enqueue("req-after-freeze", now + 302);
        assert_eq!(
            handle
                .inner
                .claim_worker_slot(&after_freeze, "w-slot", "sub-after-freeze")
                .err(),
            Some("notice.retry_needs_verification")
        );
    }
}
