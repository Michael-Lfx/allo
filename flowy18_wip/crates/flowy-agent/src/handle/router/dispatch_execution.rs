//! Router work dispatch orchestration: Worker spawning, rollback, and strict receipt enqueue.

use std::collections::BTreeMap;
use std::sync::Arc;

use flowy_agent_core::{
    AcceptanceQueue, DispatchOrigin, DispatchRecord, PromptSubmission,
    ReceiptState, SessionOrigin, SessionRole, SessionWorkspace,
    SubmissionAttribution, WorkAccessMode, types::CancelToken,
};

use super::dispatch_planner::{
    dispatch_fingerprint_for_request, dispatch_goal_key,
    gate_open_goal_dispatch, gate_same_production_goal,
    resolve_dispatch_expected_deliverables,
    resolve_dispatch_expected_deliverables_with_fallback, stamped_fingerprint,
};
use super::managed_plan::guard_dispatch_directory_hijack;
use super::ownership_guard::{
    resolve_dispatch_target_scope, validate_dependency_spec,
    verify_child_ownership,
};
use super::{DispatchWorkRequest, DispatchWorkResult};
use crate::handle::router_tasks::PlannedDispatch;
use crate::handle::{
    AgentRuntime, AgentUpdate, ChatLine, ChatProjection, LiveSessionState,
    Ordering, RouterTurnSubmissionContext, TurnStatus, lock,
    log_storage_io_error, next_stamp, normalize_skill_invocations, now_ms,
    persist_index,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DispatchIntent {
    Standard,
    ProjectXlsxPreflight,
}

impl AgentRuntime {
    /// Rebuild missing registrations even if the previous host died after
    /// accepting work and before it saved the router ledger.
    pub(in crate::handle) fn recover_open_goals(
        &self,
        engine: &flowy_agent_core::Engine,
    ) {
        let _dispatch = lock(&self.state.dispatch);
        let Ok(receipts) = AcceptanceQueue::new(self.state.root.clone())
            .non_cancelled_work_receipts(None)
        else {
            self.state.report_storage_error();
            return;
        };
        let routers: std::collections::BTreeSet<_> = receipts
            .iter()
            .filter(|receipt| {
                !receipt.cancelled && receipt.origin_message_id.is_some()
            })
            .filter_map(|receipt| receipt.router_session_id.as_deref())
            .collect();
        for router_id in routers {
            if !engine
                .with_session(router_id, |record| {
                    record.role == SessionRole::Router
                })
                .unwrap_or(false)
            {
                continue;
            }
            let workers = engine.child_sessions(router_id);
            if engine
                .update_open_goals(router_id, |record| {
                    super::dispatch_planner::recover_goal_steps(
                        record, &receipts, &workers,
                    )
                })
                .is_err()
            {
                self.state.report_storage_error();
            }
        }
    }

    pub(in crate::handle) fn dispatch_work_from_router(
        self: &Arc<Self>,
        router_id: &str,
        req: DispatchWorkRequest,
    ) -> Result<DispatchWorkResult, &'static str> {
        self.dispatch_with_intent(router_id, req, DispatchIntent::Standard)
    }

    pub(super) fn dispatch_with_intent(
        self: &Arc<Self>,
        router_id: &str,
        req: DispatchWorkRequest,
        intent: DispatchIntent,
    ) -> Result<DispatchWorkResult, &'static str> {
        self.dispatch_checked(router_id, req, intent, None)
    }

    pub(in crate::handle) fn dispatch_plan_role(
        self: &Arc<Self>,
        router_id: &str,
        req: DispatchWorkRequest,
        scope: flowy_agent_store::RouterTaskScope,
        row: flowy_agent_store::RouterAssignment,
    ) -> Result<DispatchWorkResult, &'static str> {
        self.dispatch_checked(
            router_id,
            req,
            DispatchIntent::Standard,
            Some(PlannedDispatch { scope, row }),
        )
    }

    fn dispatch_checked(
        self: &Arc<Self>,
        router_id: &str,
        mut req: DispatchWorkRequest,
        intent: DispatchIntent,
        mut plan: Option<PlannedDispatch>,
    ) -> Result<DispatchWorkResult, &'static str> {
        if self.state.shutdown_requested.load(Ordering::Acquire) {
            return Err("HOST_SHUTTING_DOWN");
        }
        self.state.work_pool.ensure_execution_authority()?;
        let brief = req.brief.trim();
        if brief.is_empty() {
            return Err("INVALID_ARGS");
        }
        guard_dispatch_directory_hijack(
            &serde_json::Value::Null,
            &req.expected_files,
        )?;
        let explicit_request_id = req
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let dispatch_identity =
            explicit_request_id.map(|r| format!("req:{r}")).or_else(|| {
                let sub = req
                    .caller_submission_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let cid = req
                    .call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                Some(format!("call:{sub}:{cid}"))
            });
        let result = {
            let _dispatch = lock(&self.state.dispatch);
            if self.state.shutdown_requested.load(Ordering::Acquire) {
                return Err("HOST_SHUTTING_DOWN");
            }
            let engine =
                lock(&self.engine).clone().ok_or("HOST_UNAVAILABLE")?;
            let parent = engine.session(router_id).ok_or("ROUTER_NOT_FOUND")?;
            if req.automation_turn_scope.is_none()
                && !self.can_execute_router(router_id)
            {
                return Err("ROUTER_NOT_FOUND");
            }
            #[cfg(test)]
            {
                let hook =
                    lock(&self.state.before_dispatch_live_lock_hook).clone();
                if let Some(hook) = hook {
                    hook();
                }
            }
            if !lock(&self.state.live).contains_key(router_id) {
                return Err("ROUTER_NOT_FOUND");
            }
            if parent.role != SessionRole::Router {
                return Err("ROUTER_NOT_FOUND");
            }
            self.ensure_session_route_allowed(router_id)?;
            if self
                .state
                .artifact_store
                .get()
                .is_some_and(|store| store.has_active_deletion_plan(router_id))
            {
                return Err("ROUTER_DELETING");
            }
            let origin_message_id =
                req.caller_submission_id.as_deref().and_then(|sub| {
                    engine.origin_message_id_for_submission(router_id, sub)
                });
            let effective_scope = self.resolve_effective_dispatch_scope(
                &parent,
                req.caller_submission_id.as_deref(),
                origin_message_id.as_deref(),
                req.automation_turn_scope
                    .as_ref()
                    .or(req.explicit_dispatch_turn_scope.as_ref()),
            );
            if matches!(effective_scope.origin, SessionOrigin::Unknown) {
                return Err("WORK_SCOPE_DENIED");
            }
            if !effective_scope.confirmed_scope {
                self.validate_session_workspace_by_record(router_id, &parent)?;
            }
            if matches!(effective_scope.origin, SessionOrigin::Project { .. }) {
                let ws = effective_scope
                    .workspace
                    .as_ref()
                    .ok_or("project.folder_unavailable")?;
                crate::handle::validate_bound_workspace_dir(&ws.root)
                    .map_err(|_| "project.folder_unavailable")?;
            }
            let fallback_submission_ctx = if req.inherited_skills.is_empty()
                && req.context_references.is_empty()
                && req.authorized_attachments.is_empty()
            {
                origin_message_id
                    .as_deref()
                    .map(|oid| {
                        self.router_turn_submission_with_fallback(
                            router_id, oid,
                        )
                    })
                    .filter(|ctx| !ctx.is_empty())
                    .or_else(|| {
                        req.caller_submission_id.as_deref().map(|sub| {
                            self.router_turn_submission_with_fallback(
                                router_id, sub,
                            )
                        })
                    })
                    .unwrap_or_default()
            } else {
                RouterTurnSubmissionContext::default()
            };
            let mut propagated_context = RouterTurnSubmissionContext {
                inherited_skills: normalize_skill_invocations(
                    if req.inherited_skills.is_empty() {
                        &fallback_submission_ctx.inherited_skills
                    } else {
                        &req.inherited_skills
                    },
                ),
                context_references: if req.context_references.is_empty() {
                    fallback_submission_ctx.context_references
                } else {
                    req.context_references.clone()
                },
                authorized_attachments: if req.authorized_attachments.is_empty()
                {
                    fallback_submission_ctx.authorized_attachments
                } else {
                    req.authorized_attachments.clone()
                },
            };
            if propagated_context.authorized_attachments.is_empty()
                && propagated_context.context_references.is_empty()
                && req.automation_turn_scope.is_none()
                && req.target_object_ids.is_empty()
                && let Some(origin) = origin_message_id.as_deref()
            {
                propagated_context.authorized_attachments =
                    super::retry_attachments::recover(
                        &self.state.root,
                        &engine,
                        &parent,
                        origin,
                        &effective_scope,
                        &req,
                    )?;
            }
            let expected_deliverables = match intent {
                // The durable read role freezes an empty output contract.
                // An input filename or a later assistant reply is not a write.
                DispatchIntent::Standard
                    if plan
                        .as_ref()
                        .is_some_and(PlannedDispatch::scheduled_read)
                        && req.requested_mode
                            == Some(WorkAccessMode::ReadOnly)
                        && req.expected_files.is_empty() =>
                {
                    Vec::new()
                }
                DispatchIntent::Standard => {
                    if req.automation_turn_scope.is_some()
                        || self.is_creation_desk_context(
                            &parent,
                            req.goal_capability.as_deref(),
                        )
                    {
                        resolve_dispatch_expected_deliverables(&req)
                    } else {
                        let caller_submission =
                            req.caller_submission_id.as_deref();
                        let live_assistant_texts: Vec<String> = lock(
                            &self.state.live,
                        )
                        .get(router_id)
                        .map_or_else(Vec::new, |entry| {
                            let live_turn_matches = entry
                                .projection
                                .lines
                                .iter()
                                .rev()
                                .find_map(|line| match line {
                                    ChatLine::User { message_id, .. } => Some(
                                        caller_submission.is_some_and(|sub| {
                                            message_id.as_deref() == Some(sub)
                                        }),
                                    ),
                                    _ => None,
                                })
                                .unwrap_or(false);
                            if live_turn_matches {
                                entry
                                    .projection
                                    .active_turn_assistant_texts()
                                    .into_iter()
                                    .map(str::to_owned)
                                    .collect()
                            } else {
                                Vec::new()
                            }
                        });
                        resolve_dispatch_expected_deliverables_with_fallback(
                            &parent,
                            &live_assistant_texts,
                            &req,
                        )
                    }
                }
                DispatchIntent::ProjectXlsxPreflight => {
                    // Never erase a claim, inherit obligations or downgrade an
                    // existing worker. This fresh session is actually read-only:
                    // the host mounts only the read-only Excel Skill preflight.
                    if !matches!(
                        effective_scope.origin,
                        SessionOrigin::Project { .. }
                    ) || parent
                        .work_contract
                        .as_ref()
                        .is_some_and(|c| !c.required_items.is_empty())
                        || origin_message_id.as_deref().is_some_and(|oid| {
                            parent.resolved_target_locks.contains_key(oid)
                        })
                        || req.target_work_id.is_some()
                        || !req.target_object_ids.is_empty()
                        || req.dependency.is_some()
                        || !req.expected_files.is_empty()
                    {
                        return Err(
                            "XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK",
                        );
                    }
                    let ws = effective_scope
                        .workspace
                        .as_ref()
                        .ok_or("project.folder_unavailable")?;
                    crate::handle::validate_bound_workspace_dir(&ws.root)?;
                    req.requested_mode = Some(WorkAccessMode::ReadOnly);
                    Vec::new()
                }
            };
            let payload = dispatch_fingerprint_for_request(
                &req,
                brief,
                &expected_deliverables,
                &propagated_context,
            );
            let goal_key = dispatch_goal_key(&req, &effective_scope)?;
            let queue = AcceptanceQueue::new(self.state.root.clone());
            // A missing journal must not be confused with a negative lookup.
            // In particular a legacy key with no recorded intent is replay-only.
            let tracks_goal = intent == DispatchIntent::Standard
                && req.automation_turn_scope.is_none()
                && origin_message_id.as_ref().is_some_and(|origin| {
                    !req.completes_request
                        || parent
                            .open_goals
                            .iter()
                            .any(|g| &g.origin_message_id == origin)
                });
            let fingerprint = stamped_fingerprint(
                &payload,
                &goal_key,
                req.completes_request,
                tracks_goal,
            );
            if let Some(planned) = &mut plan {
                planned.validate(self, &parent)?;
                if origin_message_id.as_ref() != Some(&planned.row.origin_id)
                    || explicit_request_id
                        != Some(planned.row.assignment_id.as_str())
                    || super::space_state::canonical_context_scope_key(
                        &effective_scope.origin,
                        effective_scope
                            .workspace
                            .as_ref()
                            .map(|ws| ws.root.as_path()),
                    )
                    .as_ref()
                        != Some(&planned.scope.scope_key)
                {
                    return Err("WORK_SCOPE_DENIED");
                }
                if planned.row.phase
                    != flowy_agent_store::AssignmentPhase::Prepared
                {
                    return planned.recover(
                        self,
                        &engine,
                        &queue,
                        &fingerprint,
                        tracks_goal,
                    );
                }
            }
            let previous = if let Some(old) = explicit_request_id
                .and_then(|key| parent.dispatch_requests.get(key))
            {
                Some(old.fingerprint.clone())
            } else {
                queue
                    .find_by_dispatch_identity(
                        router_id,
                        dispatch_identity.as_deref(),
                        explicit_request_id,
                    )
                    .map_err(|_| "STORAGE_ERROR")?
                    .map(|receipt| {
                        receipt
                            .dispatch_fingerprint
                            .ok_or("IDEMPOTENCY_CONFLICT")
                    })
                    .transpose()?
            };
            if let Some(old) = previous {
                if plan.is_some() {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                // Replaying the same call can observe a different open-goal
                // set. Only the original stamp controls step registration.
                let matches_request = old == payload
                    || old == fingerprint
                    || (req.completes_request
                        && old
                            == stamped_fingerprint(
                                &payload,
                                &goal_key,
                                true,
                                !tracks_goal,
                            ));
                if !matches_request {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                let dedup = self
                    .lookup_idempotent_dispatch(
                        &engine,
                        router_id,
                        explicit_request_id,
                        dispatch_identity.as_deref(),
                        &old,
                        None,
                    )?
                    .ok_or("IDEMPOTENCY_CONFLICT")?;
                if tracks_goal {
                    self.reconcile_dispatch_steps(
                        &engine, router_id, &queue, false,
                    )?;
                }
                return Ok(dedup);
            }
            if let Some(origin) = origin_message_id.as_deref() {
                gate_open_goal_dispatch(
                    &engine, router_id, &parent, origin, brief,
                )?;
            }

            let (effective_target, resolved_target_lock) =
                resolve_dispatch_target_scope(
                    &engine,
                    &self.state.root,
                    &parent,
                    &effective_scope,
                    &req,
                    brief,
                    origin_message_id.as_deref(),
                )?;

            if intent == DispatchIntent::ProjectXlsxPreflight
                && (effective_target.is_some()
                    || resolved_target_lock.is_some())
            {
                return Err("XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK");
            }
            // A fresh Home worker gets its own empty directory, even in full
            // access mode. Resolve continuations and confirmed locks first.
            if matches!(effective_scope.origin, SessionOrigin::Home)
                && effective_target.is_none()
                && resolved_target_lock.is_none()
                && (req.requires_existing_project
                    || (req.dependency.is_none()
                        && propagated_context
                            .authorized_attachments
                            .is_empty()
                        && propagated_context.context_references.is_empty()
                        && super::ownership_guard::needs_local_project(brief)))
            {
                return Err("PROJECT_WORKSPACE_REQUIRED");
            }
            gate_same_production_goal(
                &engine,
                &parent,
                &queue,
                origin_message_id.as_deref(),
                &req,
                &goal_key,
            )?;
            if let Some(dep) = req.dependency.as_ref() {
                validate_dependency_spec(
                    &engine,
                    router_id,
                    effective_target.as_deref(),
                    dep,
                )?;
            }

            let now = now_ms();
            if let Err(err) = self.state.work_pool.ensure_queue_capacity() {
                return Err(
                    if let flowy_agent_store::StoreError::QueueFull { .. } = err
                    {
                        "WORK_QUEUE_FULL"
                    } else {
                        self.state.report_storage_error();
                        "STORAGE_ERROR"
                    },
                );
            }
            let (worker_id, access_mode, created_new, created_home_workspace) =
                if let Some(target_id) = effective_target {
                    let worker =
                        verify_child_ownership(&engine, router_id, &target_id)?;
                    self.validate_session_workspace_by_record(
                        &target_id, &worker,
                    )?;
                    crate::handle::queue::ensure_work_effects_settled(
                        &self.state.root,
                        &target_id,
                    )?;
                    if !lock(&self.state.live).contains_key(&target_id) {
                        return Err("WORK_NOT_FOUND");
                    }
                    if worker.access_mode == WorkAccessMode::ReadOnly
                        && req.requested_mode == Some(WorkAccessMode::ReadWrite)
                    {
                        return Err("ACCESS_MODE_ESCALATION_DENIED");
                    }
                    if worker.access_mode == WorkAccessMode::ReadOnly
                        && !expected_deliverables.is_empty()
                    {
                        return Err(
                            "READ_ONLY_WORKER_CANNOT_DELIVER_FILES: create a new read_write task instead of escalating this read_only worker",
                        );
                    }
                    if let Some(planned) = &mut plan {
                        if worker.access_mode
                            != req.requested_mode.ok_or("WORK_SCOPE_DENIED")?
                            || !PlannedDispatch::worker_in_scope(
                                &planned.scope,
                                &worker,
                            )
                            || self.is_session_busy_or_active(&target_id)
                        {
                            return Err("WORK_SCOPE_DENIED");
                        }
                        let revision = worker
                            .current_task_version()
                            .checked_add(1)
                            .ok_or("ASSIGNMENT_CONFLICT")?;
                        planned.reserve(self, &target_id, revision)?;
                    }
                    (target_id, worker.access_mode, false, None)
                } else {
                    let mode =
                        req.requested_mode.unwrap_or(WorkAccessMode::ReadWrite);
                    if mode == WorkAccessMode::ReadOnly
                        && !expected_deliverables.is_empty()
                    {
                        return Err(
                            "READ_ONLY_WORKER_CANNOT_DELIVER_FILES: use read_write when the task requires file deliverables",
                        );
                    }
                    let worker_id = format!("w-{}", next_stamp());
                    if let Some(planned) = &mut plan {
                        planned.reserve(self, &worker_id, 1)?;
                    }
                    let (
                        origin,
                        session_workspace,
                        home_dir,
                        live_worker_workspace,
                    ) = if let Some(ref target_lock) = resolved_target_lock {
                        let safe_root =
                            crate::handle::validate_bound_workspace_dir(
                                &target_lock.workspace_root,
                            )?;
                        let proj_id = target_lock
                            .project_id
                            .clone()
                            .map(|id| id.trim().to_owned())
                            .filter(|id| !id.is_empty())
                            .or_else(|| {
                                effective_scope.project_id_for_root(&safe_root)
                            })
                            .unwrap_or_default();
                        let live_ws = crate::AgentWorkspace {
                            project_id: proj_id.clone(),
                            root: safe_root.clone(),
                        };
                        (
                            SessionOrigin::Project {
                                project_id: (!proj_id.is_empty())
                                    .then_some(proj_id),
                            },
                            Some(SessionWorkspace { root: safe_root }),
                            None,
                            Some(live_ws),
                        )
                    } else {
                        match &effective_scope.origin {
                            SessionOrigin::Home => {
                                let root = self
                                    .state
                                    .root
                                    .join("sessions")
                                    .join("workspaces")
                                    .join(&worker_id);
                                flowy_core::fs::create_dir_all(&root).map_err(
                                    |error| {
                                        log_storage_io_error(
                                            "create worker workspace",
                                            &root,
                                            &error,
                                        );
                                        "STORAGE_ERROR"
                                    },
                                )?;
                                (
                                    SessionOrigin::Home,
                                    Some(SessionWorkspace {
                                        root: root.clone(),
                                    }),
                                    Some(root),
                                    None,
                                )
                            }
                            SessionOrigin::Project { .. } => {
                                let ws = effective_scope
                                    .workspace
                                    .as_ref()
                                    .ok_or("project.folder_unavailable")?;
                                let safe_root =
                                    crate::handle::validate_bound_workspace_dir(
                                        &ws.root,
                                    )?;
                                let proj_id = effective_scope
                                    .project_id()
                                    .unwrap_or_default();
                                let live_ws = crate::AgentWorkspace {
                                    project_id: proj_id.clone(),
                                    root: safe_root.clone(),
                                };
                                (
                                    SessionOrigin::Project {
                                        project_id: (!proj_id.is_empty())
                                            .then_some(proj_id),
                                    },
                                    Some(SessionWorkspace { root: safe_root }),
                                    None,
                                    Some(live_ws),
                                )
                            }
                            SessionOrigin::Unknown => {
                                return Err("WORK_SCOPE_DENIED");
                            }
                        }
                    };
                    let worker_title = resolve_worker_title(&req, brief);
                    if engine
                        .insert_session(flowy_agent_core::SessionRecord {
                            id: worker_id.clone(),
                            title: worker_title.clone(),
                            titled: true,
                            updated_at: now,
                            origin: origin.clone(),
                            workspace: session_workspace.clone(),
                            role: SessionRole::Worker,
                            root_session_id: Some(router_id.to_owned()),
                            access_mode: mode,
                            active_task_version: Some(1),
                            worker_provenance: if req
                                .automation_turn_scope
                                .is_some()
                            {
                                flowy_agent_core::WorkerProvenance::Automation
                            } else {
                                flowy_agent_core::WorkerProvenance::Interactive
                            },
                            xlsx_preflight: intent
                                == DispatchIntent::ProjectXlsxPreflight,
                            last_route_key: parent.last_route_key.clone(),
                            ..Default::default()
                        })
                        .is_err()
                    {
                        if let Some(dir) = home_dir.as_deref() {
                            let _ = flowy_core::fs::remove_dir_all(dir);
                        }
                        return Err("STORAGE_ERROR");
                    }
                    lock(&self.state.live).insert(
                        worker_id.clone(),
                        LiveSessionState {
                            projection: ChatProjection::new(),
                            title: worker_title,
                            titled: true,
                            pinned: false,
                            archived: false,
                            auto_title_pending: false,
                            auto_title_in_flight: false,
                            auto_title_attempts: 0,
                            title_signal: CancelToken::new(),
                            status: TurnStatus::Idle,
                            updated_at: now,
                            turn_started_at: None,
                            workspace: live_worker_workspace,
                            origin,
                            session_workspace,
                            heartbeat: None,
                            role: SessionRole::Worker,
                            root_session_id: Some(router_id.to_owned()),
                            access_mode: mode,
                            active_turn_is_internal: false,
                            active_turn_prev_status: None,
                            card_receipts: BTreeMap::new(),
                            active_dispatch_receipt_id: None,
                            last_route_key: parent.last_route_key,
                            matter_id: None,
                            created_in_service_epoch: Some(
                                self.service_epoch(),
                            ),
                        },
                    );
                    if persist_index(&self.state).is_err() {
                        self.state.report_storage_error();
                    }
                    (worker_id, mode, true, home_dir)
                };

            let rollback_new_worker = || {
                if created_new {
                    let _ = engine.remove_session(&worker_id);
                    lock(&self.state.live).remove(&worker_id);
                    if let Some(dir) = created_home_workspace.as_deref() {
                        let _ = flowy_core::fs::remove_dir_all(dir);
                    }
                    let _ = persist_index(&self.state);
                }
            };

            if let Some(ref target_lock) = resolved_target_lock
                && engine
                    .set_scoped_target_lock(
                        &worker_id,
                        Some(target_lock.clone()),
                    )
                    .is_err()
            {
                rollback_new_worker();
                return Err("STORAGE_ERROR");
            }

            #[cfg(test)]
            {
                let hook =
                    lock(&self.state.before_worker_strict_enqueue_hook).clone();
                if let Some(hook) = hook
                    && let Err(injected) = hook(router_id, &worker_id)
                {
                    rollback_new_worker();
                    return Err(injected);
                }
            }

            let initial_task_version = match &plan {
                None => created_new.then_some(1),
                Some(planned) => Some(
                    planned
                        .row
                        .contract_rev
                        .and_then(|r| u32::try_from(r).ok())
                        .ok_or("ASSIGNMENT_CONFLICT")?,
                ),
            };
            if created_new {
                lock(&self.state.worker_task_versions)
                    .insert(worker_id.clone(), 1);
            }
            if let Some(dep) = req.dependency.as_ref() {
                validate_dependency_spec(
                    &engine,
                    router_id,
                    Some(&worker_id),
                    dep,
                )?;
                if engine
                    .set_work_dependency(&worker_id, Some(dep.clone()))
                    .is_err()
                {
                    rollback_new_worker();
                    self.state.report_storage_error();
                    return Err("STORAGE_ERROR");
                }
            }
            if engine
                .note_goal_capability(
                    &worker_id,
                    req.goal_capability.as_deref(),
                )
                .is_err()
            {
                rollback_new_worker();
                self.state.report_storage_error();
                return Err("STORAGE_ERROR");
            }
            if crate::handle::gate_trace::enabled() {
                tracing::debug!(
                    target: "flowy.delivery_gate", stage = "dispatch_plan",
                    router_submission = req.caller_submission_id.as_deref().map(crate::handle::gate_trace::opaque),
                    call_ref = req.call_id.as_deref().map(crate::handle::gate_trace::opaque),
                    work_ref = crate::handle::gate_trace::opaque(&worker_id),
                    required_count = expected_deliverables.len(),
                    requested_paths = req.expected_files.len(),
                    "dispatch plan"
                );
            }
            let dispatch_origin = DispatchOrigin {
                router_session_id: Some(router_id.to_owned()),
                origin_message_id: origin_message_id.clone(),
                dispatch_identity: dispatch_identity.clone(),
                dispatch_fingerprint: Some(fingerprint.clone()),
                expected_task_version: initial_task_version,
                expected_deliverables,
                expected_write_paths: req.expected_files.clone(),
                dependency: req.dependency.clone(),
            };
            let worker_submission =
                (!propagated_context.is_empty()).then(|| PromptSubmission {
                    text: brief.to_owned(),
                    display_text: None,
                    skills: propagated_context.inherited_skills,
                    references: propagated_context.context_references,
                    attachments: propagated_context.authorized_attachments,
                    quote: None,
                });
            let receipt_result = if let Some(planned) = &plan {
                planned.accept(
                    &queue,
                    &worker_id,
                    worker_submission.unwrap_or_else(|| PromptSubmission {
                        text: brief.into(),
                        display_text: None,
                        skills: vec![],
                        references: vec![],
                        attachments: vec![],
                        quote: None,
                    }),
                    dispatch_origin,
                    now,
                )
            } else {
                match worker_submission {
                    Some(structured) => queue.accept_strict_with_submission(
                        &worker_id,
                        structured,
                        explicit_request_id,
                        dispatch_origin,
                        now,
                    ),
                    None => queue.accept_strict_with_origin(
                        &worker_id,
                        brief,
                        explicit_request_id,
                        dispatch_origin,
                        now,
                    ),
                }
            };
            let Ok(receipt) = receipt_result else {
                if plan.is_none() {
                    rollback_new_worker();
                }
                self.state.report_storage_error();
                return Err("STORAGE_ERROR");
            };
            let worker_ws_root =
                lock(&self.state.live).get(&worker_id).and_then(|s| {
                    s.session_workspace
                        .as_ref()
                        .map(|ws| ws.root.clone())
                        .or_else(|| {
                            s.workspace.as_ref().map(|ws| ws.root.clone())
                        })
                });
            if let Some(planned) = &mut plan {
                let payload_json = serde_json::to_string(&receipt)
                    .map_err(|_| "STORAGE_ERROR")?;
                planned.bind(
                    self,
                    &receipt,
                    worker_ws_root.as_deref(),
                    payload_json,
                )?;
            } else if let Err(err) = self.state.work_pool.enqueue_worker(
                &receipt,
                &engine.session(&worker_id).ok_or("STORAGE_ERROR")?,
            ) {
                let _ = queue.cancel(&receipt.id, now_ms());
                rollback_new_worker();
                return Err(
                    if let flowy_agent_store::StoreError::QueueFull { .. } = err
                    {
                        "WORK_QUEUE_FULL"
                    } else {
                        self.state.report_storage_error();
                        "STORAGE_ERROR"
                    },
                );
            }
            #[cfg(test)]
            {
                let hook = lock(
                    &self.state.after_worker_strict_enqueue_before_ledger_hook,
                )
                .clone();
                if let Some(hook) = hook
                    && let Err(injected) = hook(router_id, &worker_id)
                {
                    return Err(injected);
                }
            }
            if let Some(req_id) = explicit_request_id
                && engine
                    .record_dispatch_request(
                        router_id,
                        DispatchRecord {
                            request_id: req_id.to_owned(),
                            fingerprint,
                            worker_id: worker_id.clone(),
                            receipt_id: receipt.id.clone(),
                            origin_message_id: origin_message_id.clone(),
                            dispatch_identity: dispatch_identity.clone(),
                            created_at_ms: now,
                        },
                    )
                    .is_err()
            {
                if plan.is_some() {
                    return Err("STORAGE_ERROR");
                }
                let _ = queue.cancel(&receipt.id, now_ms());
                self.state.work_pool.settle_task_status(
                    &receipt.id,
                    flowy_agent_store::WorkQueueStatus::Cancelled,
                );
                rollback_new_worker();
                self.state.report_storage_error();
                return Err("STORAGE_ERROR");
            }
            tracing::info!(
                target: "flowy.timeline",
                event = "dispatch_accepted",
                receipt_id = %receipt.id,
                work_id = %worker_id,
                origin_message_id = origin_message_id.as_deref().unwrap_or(""),
                root_session_id = %router_id,
                mode = ?access_mode,
                "work accepted into durable queue"
            );
            if tracks_goal {
                // Both queues are durable. On an index error recovery can
                // register this dispatch without another enqueue.
                self.reconcile_dispatch_steps(
                    &engine, router_id, &queue, true,
                )?;
            }
            let recorded = engine.record_worker_receipt_attribution(
                &worker_id,
                &receipt.id,
                SubmissionAttribution {
                    router_session_id: Some(router_id.to_owned()),
                    origin_message_id,
                    dispatch_identity,
                    receipt_id: Some(receipt.id.clone()),
                    attempt_id: None,
                },
            );
            if let Some(planned) = &plan {
                recorded.map_err(|_| "STORAGE_ERROR")?;
                planned.publish(self)?;
            }
            self.state.push_update(AgentUpdate::Receipt {
                id: receipt.id.clone(),
                state: ReceiptState::Queued,
            });
            self.state.push_update(AgentUpdate::Session {
                id: router_id.to_owned(),
            });
            DispatchWorkResult {
                work_id: worker_id,
                receipt_id: receipt.id,
                status: "queued".to_owned(),
                access_mode,
                deduplicated: false,
            }
        };
        if self.state.autonomous_drain.load(Ordering::Acquire) {
            self.kick_autonomous_drain();
        }
        Ok(result)
    }
}

fn resolve_worker_title(req: &DispatchWorkRequest, brief: &str) -> String {
    if let Some(explicit) = req
        .title
        .as_deref()
        .map(|raw| {
            crate::title::clamp_title(raw, crate::title::TITLE_MAX_CHARS)
        })
        .filter(|s| !s.is_empty())
    {
        return explicit;
    }
    let mut basenames: Vec<String> = Vec::new();
    for raw in &req.expected_files {
        let trimmed =
            raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        let Some(name) = std::path::Path::new(trimmed)
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('.'))
        else {
            continue;
        };
        if !basenames
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            basenames.push(name.to_owned());
        }
    }
    if !basenames.is_empty() {
        let summary = basenames.join("、");
        let clamped = crate::title::clamp_manual_title(
            &summary,
            crate::title::TITLE_MAX_CHARS,
        );
        if !clamped.is_empty() {
            return clamped;
        }
    }
    crate::title::clamp_title(
        &crate::title::fallback_title(brief, crate::title::TITLE_MAX_CHARS),
        crate::title::TITLE_MAX_CHARS,
    )
}

#[cfg(test)]
mod tests {
    use super::DispatchWorkRequest;
    use crate::config::LlmConfig;
    use crate::handle::{AgentHandle, lock};
    use flowy_agent_core::{SessionIndex, SessionRole, WorkAccessMode};

    #[test]
    fn new_worker_dispatch_persists_initial_title_and_version_in_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let handle = AgentHandle::with_config(
            dir.path().to_path_buf(),
            LlmConfig::default(),
        );
        handle.set_autonomous_drain(false);
        let router = handle.create_router_session().expect("create router");

        let sent = handle
            .inner
            .dispatch_work_from_router(
                &router,
                DispatchWorkRequest {
                    title: Some("Inspect metrics".to_owned()),
                    brief: "inspect metrics".to_owned(),
                    requested_mode: Some(WorkAccessMode::ReadOnly),
                    request_id: Some("req-single-snapshot".to_owned()),
                    ..Default::default()
                },
            )
            .expect("dispatch new worker");
        assert!(!sent.deduplicated);

        // Brand-new Worker creation persists title, titled=true, and
        // active_task_version=Some(1) in the initial Snapshot (1 write),
        // followed only by the post-enqueue receipt attribution MetadataPatch
        // (2 JSONL entries total instead of 4).
        let log_path =
            SessionIndex::session_log_path(dir.path(), &sent.work_id);
        let raw =
            flowy_core::fs::read_to_string(&log_path).expect("read worker log");
        let entries: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).expect("parse jsonl entry"))
            .collect();
        assert_eq!(
            entries.len(),
            2,
            "new worker log should contain only initial snapshot + receipt attribution patch"
        );
        assert_eq!(entries[0]["op"].as_str(), Some("snapshot"));
        assert_eq!(
            entries[0]["record"]["title"].as_str(),
            Some("Inspect metrics")
        );
        assert_eq!(entries[0]["record"]["titled"].as_bool(), Some(true));
        assert_eq!(
            entries[0]["record"]["active_task_version"].as_u64(),
            Some(1)
        );
        assert_eq!(entries[1]["op"].as_str(), Some("metadata_patch"));

        // Reloading from disk preserves all creation metadata and receipt attribution.
        let reloaded = SessionIndex::load(dir.path()).expect("reload index");
        let worker = reloaded.get(&sent.work_id).expect("worker persisted");
        assert_eq!(worker.role, SessionRole::Worker);
        assert_eq!(worker.root_session_id.as_deref(), Some(router.as_str()));
        assert_eq!(worker.title, "Inspect metrics");
        assert!(worker.titled);
        assert_eq!(worker.active_task_version, Some(1));
        assert!(worker.receipt_attributions.contains_key(&sent.receipt_id));

        assert_eq!(
            lock(&handle.inner.state.worker_task_versions)
                .get(&sent.work_id)
                .copied(),
            Some(1)
        );
        let works = handle.child_works(&router);
        assert_eq!(works.len(), 1);
        assert_eq!(works[0].work_id, sent.work_id);
        assert_eq!(works[0].title, "Inspect metrics");
        assert_eq!(works[0].contract_revision, Some(1));

        // Reusing an existing Worker preserves its original title and version.
        let reused = handle
            .inner
            .dispatch_work_from_router(
                &router,
                DispatchWorkRequest {
                    title: Some("Follow-up title ignored".to_owned()),
                    brief: "follow-up check".to_owned(),
                    requested_mode: Some(WorkAccessMode::ReadOnly),
                    target_work_id: Some(sent.work_id.clone()),
                    request_id: Some("req-reuse-worker".to_owned()),
                    ..Default::default()
                },
            )
            .expect("dispatch reused worker");
        assert_eq!(reused.work_id, sent.work_id);
        let reloaded_after =
            SessionIndex::load(dir.path()).expect("reload index after reuse");
        let reused_worker = reloaded_after
            .get(&sent.work_id)
            .expect("reused worker persisted");
        assert_eq!(reused_worker.title, "Inspect metrics");
        assert!(reused_worker.titled);
        assert_eq!(reused_worker.active_task_version, Some(1));
        assert!(
            reused_worker
                .receipt_attributions
                .contains_key(&reused.receipt_id)
        );

        handle.prepare_shutdown();
        drop(handle);
    }
}
