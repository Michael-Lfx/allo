//! Disambiguation resume planning and staged pending-card resolution scheduling.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_agent_core::{
    SessionOrigin, SessionRole, TrackedObjectKind, WorkContract,
};

use crate::handle::approval_gate::DenialRollback;
use crate::handle::{
    AgentRuntime, AgentUpdate, ApprovedToolGrant, CardActionOutcome, ChatLine,
    Engine, MessageSource, Ordering, PendingCard, ProviderApprovalBinding,
    ResumedSubmission, ScopedFileEditLock, SessionRecord, TurnStatus,
    WorkspaceTargetCandidate, lock, now_ms, persist_index,
};

pub(super) struct CardResumeSpec<'a> {
    pub(super) engine: &'a Engine,
    pub(super) session_id: &'a str,
    pub(super) card_id: &'a str,
    pub(super) removed_card: PendingCard,
    pub(super) previous_contract: Option<WorkContract>,
    pub(super) visible_prompt: &'a str,
    pub(super) resumed: ResumedSubmission,
    pub(super) approval_grant: Option<ApprovedToolGrant>,
    pub(super) restored_pending_binding:
        Option<(String, String, ProviderApprovalBinding)>,
    pub(super) denial_rollback: DenialRollback,
}

pub(super) struct DisambigResumePlan {
    pub(super) updated_contract: Option<WorkContract>,
    pub(super) previous_contract: Option<WorkContract>,
    pub(super) scoped_target_lock: Option<ScopedFileEditLock>,
    pub(super) visible_prompt: String,
    pub(super) resumed: ResumedSubmission,
}

pub(super) struct DisambigResumeAuthority<'a> {
    pub(super) previous_contract_override: Option<&'a WorkContract>,
    pub(super) trusted_turn_scope: Option<&'a flowy_agent_core::TurnScope>,
}

fn resolve_card_candidate_root(
    engine: &Engine,
    state_root: &Path,
    record: &SessionRecord,
    candidate_id: &str,
    cand: &WorkspaceTargetCandidate,
    trusted_turn_scope: Option<&flowy_agent_core::TurnScope>,
) -> Option<PathBuf> {
    let resolved = crate::handle::router::resolve_candidate_workspace_root(
        engine,
        state_root,
        record,
        candidate_id,
        cand,
    )?;
    let safe_root =
        crate::handle::validate_bound_workspace_dir(&resolved).ok()?;
    if let Some(scope) = trusted_turn_scope {
        return match (&scope.origin, &scope.workspace) {
            (SessionOrigin::Project { .. }, Some(ws)) => {
                crate::handle::target_scope::workspace_roots_equal(
                    &ws.root, &safe_root,
                )
                .then_some(safe_root)
            }
            (SessionOrigin::Home, None) => {
                let mut matched: Vec<PathBuf> = Vec::new();
                for child in engine.child_sessions(&record.id) {
                    if child.origin == scope.origin
                        && child.target_candidates.contains_key(candidate_id)
                        && let Some(ws) = child.workspace.as_ref()
                        && crate::handle::target_scope::workspace_roots_equal(
                            &ws.root, &safe_root,
                        )
                        && !matched.iter().any(|root| {
                            crate::handle::target_scope::workspace_roots_equal(
                                root, &safe_root,
                            )
                        })
                    {
                        matched.push(ws.root.clone());
                    }
                }
                (!matched.is_empty()).then_some(safe_root)
            }
            _ => None,
        };
    }
    Some(safe_root)
}

fn resolve_candidate_project_id(
    engine: &Engine,
    state_root: &Path,
    record: &SessionRecord,
    chosen_id: &str,
    cand: &WorkspaceTargetCandidate,
    safe_ws_root: &Path,
    trusted_turn_scope: Option<&flowy_agent_core::TurnScope>,
) -> Result<Option<String>, &'static str> {
    let cand_pid = cand
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if let Some(scope) = trusted_turn_scope {
        let scope_pid = match &scope.origin {
            SessionOrigin::Project { project_id } => project_id
                .clone()
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty()),
            _ => None,
        };
        if let (Some(cand_pid), Some(scope_pid)) =
            (cand_pid, scope_pid.as_deref())
            && cand_pid != scope_pid
        {
            return Err("notice.target_changed_reselect");
        }
        return Ok(scope_pid);
    }
    if let Some(pid) = cand_pid {
        return Ok(Some(pid.to_owned()));
    }
    if let Some(origin) = cand.origin_message_id.as_deref() {
        if let Some(scope) =
            crate::handle::router::space_state::lookup_turn_workspace_scope_with_record(
                state_root,
                record,
                None,
                Some(origin),
            )
            && scope.workspace.as_ref().is_some_and(|ws| {
                crate::handle::target_scope::workspace_roots_equal(
                    &ws.root,
                    safe_ws_root,
                )
            })
        {
            return Ok(scope.project_id());
        }
        return Ok(None);
    }
    if let SessionOrigin::Project {
        project_id: Some(pid),
    } = &record.origin
        && !pid.trim().is_empty()
        && record.workspace.as_ref().is_some_and(|ws| {
            crate::handle::target_scope::workspace_roots_equal(
                &ws.root,
                safe_ws_root,
            )
        })
    {
        return Ok(Some(pid.trim().to_owned()));
    }
    let mut child_pids: Vec<String> = Vec::new();
    for child in engine.child_sessions(&record.id) {
        if child.target_candidates.contains_key(chosen_id)
            && let SessionOrigin::Project {
                project_id: Some(pid),
            } = &child.origin
            && !pid.trim().is_empty()
            && child.workspace.as_ref().is_some_and(|ws| {
                crate::handle::target_scope::workspace_roots_equal(
                    &ws.root,
                    safe_ws_root,
                )
            })
        {
            let pid = pid.trim().to_owned();
            if !child_pids.contains(&pid) {
                child_pids.push(pid);
            }
        }
    }
    match child_pids.len() {
        0 => Ok(None),
        1 => Ok(child_pids.into_iter().next()),
        _ => Err("notice.target_changed_reselect"),
    }
}

pub(super) fn build_disambig_resume_plan(
    engine: &Engine,
    state_root: &Path,
    record: &SessionRecord,
    card: &PendingCard,
    object_ids: &[String],
    origin_message_id: Option<String>,
    authority: DisambigResumeAuthority<'_>,
) -> Result<DisambigResumePlan, &'static str> {
    let DisambigResumeAuthority {
        previous_contract_override,
        trusted_turn_scope,
    } = authority;
    let PendingCard::Disambiguation {
        card_id,
        prompt,
        impact_boundary,
        options,
        allow_multi,
        dispatch_receipt_id,
        submission: card_submission,
        ..
    } = card
    else {
        return Err("notice.card_selection_invalid");
    };
    if object_ids.is_empty() {
        return Err("notice.card_selection_empty");
    }
    if !*allow_multi && object_ids.len() > 1 {
        return Err("notice.card_selection_invalid");
    }
    let valid = object_ids
        .iter()
        .all(|oid| options.iter().any(|opt| opt.object_id == *oid));
    if !valid {
        return Err("notice.card_selection_invalid");
    }
    let resume_identity = Some(format!("resume:{card_id}"));
    if record.role == SessionRole::Router {
        let candidate_ids: Vec<&String> = object_ids
            .iter()
            .filter(|oid| crate::handle::target_scope::is_candidate_id(oid))
            .collect();
        if !candidate_ids.is_empty() {
            if candidate_ids.len() != 1 || object_ids.len() != 1 {
                return Err("notice.card_selection_invalid");
            }
            let chosen_id = candidate_ids[0];
            let cand: WorkspaceTargetCandidate = record
                .target_candidates
                .get(chosen_id)
                .cloned()
                .ok_or("notice.target_changed_reselect")?;
            let ws_root = resolve_card_candidate_root(
                engine,
                state_root,
                record,
                chosen_id,
                &cand,
                trusted_turn_scope,
            )
            .ok_or("notice.target_changed_reselect")?;
            let current =
                crate::handle::target_scope::verify_workspace_regular_file(
                    &ws_root,
                    &cand.rel_path,
                    origin_message_id.as_deref(),
                )?;
            if !current.sha256.eq_ignore_ascii_case(&cand.sha256) {
                return Err("notice.target_changed_reselect");
            }
            let project_id = resolve_candidate_project_id(
                engine,
                state_root,
                record,
                chosen_id,
                &cand,
                &ws_root,
                trusted_turn_scope,
            )?;
            let scoped_lock = ScopedFileEditLock {
                rel_path: cand.rel_path.clone(),
                expected_sha256: cand.sha256.clone(),
                workspace_root: ws_root,
                project_id,
                card_id: Some(card_id.clone()),
                origin_message_id: origin_message_id.clone(),
            };
            let resume_prompt = format!(
                "[CardChoiceConfirmed] 原问题：{prompt}\n用户已唯一确认工作区目标文件：`{}` (target_object_id={chosen_id})\n影响边界：{impact_boundary}\n请立即调用 `dispatch_work(mode=\"read_write\", target_object_ids=[\"{chosen_id}\"], brief=...)` 仅修改该选定文件，严禁修改同名或其它未选文件；若任务超出单文件文本修改范围，请停下来说明原因并提示用户重新确认。",
                cand.rel_path
            );
            return Ok(DisambigResumePlan {
                updated_contract: None,
                previous_contract: None,
                scoped_target_lock: Some(scoped_lock),
                visible_prompt: resume_prompt.clone(),
                resumed: ResumedSubmission {
                    skip_contract_evolve: true,
                    model_prompt_override: Some(resume_prompt),
                    display_text_override: Some(String::new()),
                    skip_push_user_line: true,
                    prompt_source: MessageSource::CardResume,
                    bypass_busy_queue: true,
                    origin_message_id,
                    dispatch_identity: resume_identity,
                    turn_scope: trusted_turn_scope.cloned(),
                    ..ResumedSubmission::default()
                },
            });
        }
        let mut details = Vec::with_capacity(object_ids.len());
        for oid in object_ids {
            let label = options
                .iter()
                .find(|opt| opt.object_id == *oid)
                .map_or_else(|| oid.clone(), |opt| opt.label.clone());
            if let Some((owner_id, obj, confirmed)) =
                engine.find_child_tracked_object(&record.id, oid)
            {
                let facts_str = if confirmed.is_empty() {
                    "none".to_owned()
                } else {
                    confirmed
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let kind = match obj.kind {
                    TrackedObjectKind::Deliverable => "deliverable",
                    TrackedObjectKind::Record => "record",
                };
                details.push(format!(
                    "object_id={oid} kind={kind} label={label} owner_work_id={owner_id} confirmed_facts=[{facts_str}]"
                ));
            } else {
                details.push(format!("object_id={oid} label={label}"));
            }
        }
        let resume_prompt = format!(
            "[CardChoiceConfirmed] 原问题：{prompt}\n用户已确认选择：{}\n影响边界：{impact_boundary}\n请严格按已确认目标继续执行，不得修改未选对象。",
            details.join("；")
        );
        return Ok(DisambigResumePlan {
            updated_contract: None,
            previous_contract: None,
            scoped_target_lock: None,
            visible_prompt: resume_prompt.clone(),
            resumed: ResumedSubmission {
                skip_contract_evolve: true,
                model_prompt_override: Some(resume_prompt),
                display_text_override: Some(String::new()),
                skip_push_user_line: true,
                prompt_source: MessageSource::CardResume,
                bypass_busy_queue: true,
                origin_message_id,
                dispatch_identity: resume_identity,
                turn_scope: trusted_turn_scope.cloned(),
                ..ResumedSubmission::default()
            },
        });
    }
    let prev_contract = previous_contract_override
        .or(record.work_contract.as_ref())
        .ok_or("notice.card_selection_invalid")?;
    let updated_brief = crate::verify::apply_disambiguation_selection(
        prev_contract,
        prompt,
        object_ids,
        now_ms(),
    )?;
    let updated_wc = updated_brief.to_work_contract();
    let selected_labels: Vec<String> = options
        .iter()
        .filter(|opt| object_ids.contains(&opt.object_id))
        .map(|opt| opt.label.clone())
        .collect();
    let suffix = format!(
        "\n\n[已确认修改目标：{}；影响边界：{impact_boundary}]",
        selected_labels.join("、")
    );
    Ok(DisambigResumePlan {
        updated_contract: Some(updated_wc),
        previous_contract: Some(prev_contract.clone()),
        scoped_target_lock: None,
        visible_prompt: prompt.clone(),
        resumed: ResumedSubmission {
            contract: Some(updated_brief),
            model_prompt_suffix: Some(suffix),
            structured_submission: card_submission.clone().map(|sub| *sub),
            skip_push_user_line: true,
            // Preserve `MessageSource::User` on Worker/Standard disambiguation
            // resumes so `history.json` revision anchoring (`disambig_rcpt`)
            // matches pre-Stage-2 contract invariants.
            prompt_source: MessageSource::User,
            bypass_busy_queue: true,
            dispatch_receipt_id: dispatch_receipt_id.clone(),
            origin_message_id,
            dispatch_identity: resume_identity,
            ..ResumedSubmission::default()
        },
    })
}

impl AgentRuntime {
    pub(in crate::handle) fn schedule_pending_card_resolutions(
        self: &Arc<Self>,
    ) {
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
            || !lock(&self.config).uses_live()
        {
            return;
        }
        let engine = lock(&self.engine).clone();
        let Some(engine) = engine else {
            return;
        };
        let expected_epoch = self.service_epoch();
        let staged_sessions: Vec<String> = engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                (rec.pending_card_resolution.is_some()
                    || !rec.pending_card_resolutions.is_empty())
                    && self.is_session_route_allowed(&rec.id)
            })
            .map(|rec| rec.id)
            .collect();
        for session_id in staged_sessions {
            let weak = Arc::downgrade(self);
            self.runtime.spawn(async move {
                let Some(harness) = weak.upgrade() else {
                    return;
                };
                if harness.service_epoch() != expected_epoch {
                    return;
                }
                harness.resume_staged_card_resolution(&session_id);
            });
        }
    }

    pub(in crate::handle) fn schedule_staged_card_resolution_for(
        self: &Arc<Self>,
        session_id: &str,
    ) {
        let expected_epoch = self.service_epoch();
        let weak = Arc::downgrade(self);
        let sid = session_id.to_owned();
        self.runtime.spawn(async move {
            let Some(harness) = weak.upgrade() else {
                return;
            };
            if harness.service_epoch() != expected_epoch {
                return;
            }
            harness.resume_staged_card_resolution(&sid);
        });
    }

    fn resume_staged_card_resolution(self: &Arc<Self>, session_id: &str) {
        if !self.can_execute_target(Some(session_id)) {
            return;
        }
        let _dispatch = lock(&self.state.dispatch);
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
            || !lock(&self.config).uses_live()
            || !self.is_session_route_allowed(session_id)
            || self.is_session_busy_or_active(session_id)
        {
            return;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return;
        };
        let Some(record) = engine.session(session_id) else {
            return;
        };
        let Some(staged) = record
            .pending_card_resolutions
            .first()
            .cloned()
            .or_else(|| record.pending_card_resolution.clone())
        else {
            return;
        };
        let restore_fallback = |harness: &Self, eng: &Engine, sid: &str| {
            let _ = eng.restore_pending_card_resolution(sid);
            if let Some(session) = lock(&harness.state.live).get_mut(sid) {
                session.status = TurnStatus::WaitingForUser;
                session.updated_at = now_ms();
            }
            let _ = persist_index(&harness.state);
            harness
                .state
                .push_update(AgentUpdate::Session { id: sid.to_owned() });
            harness.state.push_update(AgentUpdate::Sessions);
        };
        if let Some(ref target_lock) = staged.scoped_target_lock
            && crate::handle::target_scope::revalidate_target_lock(target_lock)
                .is_err()
        {
            restore_fallback(self, &engine, session_id);
            return;
        }
        let Ok(trusted_turn_scope) =
            crate::handle::router::space_state::recover_card_resume_turn_scope(
                &self.state.root,
                &record,
                staged.origin_message_id.as_deref(),
            )
        else {
            restore_fallback(self, &engine, session_id);
            return;
        };
        let Ok(plan) = build_disambig_resume_plan(
            &engine,
            &self.state.root,
            &record,
            &staged.card,
            &staged.selected_object_ids,
            staged.origin_message_id.clone(),
            DisambigResumeAuthority {
                previous_contract_override: staged.previous_contract.as_ref(),
                trusted_turn_scope: trusted_turn_scope.as_ref(),
            },
        ) else {
            restore_fallback(self, &engine, session_id);
            return;
        };
        let card_id = staged.card.card_id().to_owned();
        if self
            .resume_after_card_resolution(CardResumeSpec {
                engine: &engine,
                session_id,
                card_id: &card_id,
                removed_card: staged.card,
                previous_contract: plan.previous_contract,
                visible_prompt: &plan.visible_prompt,
                resumed: plan.resumed,
                approval_grant: None,
                restored_pending_binding: None,
                denial_rollback: DenialRollback::Unchanged,
            })
            .is_err()
        {
            restore_fallback(self, &engine, session_id);
        }
    }

    pub(super) fn resume_after_card_resolution(
        self: &Arc<Self>,
        spec: CardResumeSpec<'_>,
    ) -> Result<CardActionOutcome, &'static str> {
        let CardResumeSpec {
            engine,
            session_id,
            card_id,
            removed_card,
            previous_contract,
            visible_prompt,
            mut resumed,
            approval_grant,
            restored_pending_binding,
            denial_rollback,
        } = spec;
        let is_router = engine
            .with_session(session_id, |rec| rec.role == SessionRole::Router)
            .unwrap_or(false);
        if is_router
            && matches!(resumed.prompt_source, MessageSource::CardResume)
            && resumed.turn_scope.is_none()
        {
            let Some(record) = engine.session(session_id) else {
                return Err("project.folder_unavailable");
            };
            let recovered =
                crate::handle::router::space_state::recover_card_resume_turn_scope(
                    &self.state.root,
                    &record,
                    resumed.origin_message_id.as_deref(),
                )?;
            resumed.turn_scope =
                Some(recovered.ok_or("project.folder_unavailable")?);
        }
        if !is_router && resumed.structured_submission.is_none() {
            resumed.structured_submission =
                self.latest_worker_submission(session_id);
        }
        // A slash invocation need not have a structured receipt. Restore only
        // the IDs captured when this grant was requested, then resolve them
        // again against the current catalog during prompt assembly.
        if let Some(binding) = approval_grant
            .as_ref()
            .and_then(|grant| grant.provider_binding.as_ref())
            && !binding.active_skill_ids.is_empty()
        {
            let submission = resumed
                .structured_submission
                .get_or_insert_with(Default::default);
            visible_prompt.clone_into(&mut submission.text);
            submission.skills = binding
                .active_skill_ids
                .iter()
                .map(|id| flowy_agent_core::SkillInvocationRef {
                    skill_id: id.clone(),
                    display_label: String::new(),
                })
                .collect();
        }
        let has_remaining_cards = engine
            .with_session(session_id, |rec| !rec.pending_cards.is_empty())
            .unwrap_or(false);
        if !is_router && has_remaining_cards {
            if let Some(session) = lock(&self.state.live).get_mut(session_id) {
                session.status = TurnStatus::WaitingForUser;
                session.updated_at = now_ms();
            }
            if persist_index(&self.state).is_err() {
                self.state.report_storage_error();
            }
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            return Ok(CardActionOutcome::CardResolved {
                card_id: card_id.to_owned(),
                resumed: false,
            });
        }
        if is_router && self.is_session_busy_or_active(session_id) {
            if persist_index(&self.state).is_err() {
                self.state.report_storage_error();
            }
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            self.schedule_staged_card_resolution_for(session_id);
            return Ok(CardActionOutcome::CardResolved {
                card_id: card_id.to_owned(),
                resumed: true,
            });
        }
        {
            let mut live = lock(&self.state.live);
            if let Some(session) = live.get_mut(session_id) {
                session.status = TurnStatus::Idle;
                if !has_remaining_cards {
                    let before = session.projection.lines.len();
                    session.projection.lines.retain(|line| {
                        !matches!(
                            line,
                            ChatLine::Status { text }
                                if text == TurnStatus::WaitingForUser.key()
                        )
                    });
                    if session.projection.lines.len() != before {
                        session.projection.mark_structural_mutation();
                    }
                }
            }
        }
        #[cfg(test)]
        {
            let hook = lock(&self.state.before_card_resume_submit_hook).clone();
            if let Some(hook) = hook
                && let Err(injected) = hook(session_id, card_id)
            {
                return Err(injected);
            }
        }
        let dispatch_result = (|| -> Result<(), &'static str> {
            let mut bytes = [0_u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
            let submission = u128::from_le_bytes(bytes);
            self.submit_message_targeted_locked(
                Some(session_id),
                visible_prompt,
                Some(submission),
                None,
                None,
                Some(resumed),
            )?;
            Ok(())
        })();
        if let Err(err) = dispatch_result {
            let _ = engine.abort_card_resolution(
                session_id,
                removed_card,
                previous_contract,
            );
            self.state.approvals.rollback_card_resume(
                session_id,
                approval_grant.as_ref(),
                restored_pending_binding,
                denial_rollback,
            );
            {
                let mut live = lock(&self.state.live);
                if let Some(session) = live.get_mut(session_id) {
                    session.status = TurnStatus::WaitingForUser;
                    let already_waiting = matches!(
                        session.projection.lines.last(),
                        Some(ChatLine::Status { text })
                            if text == TurnStatus::WaitingForUser.key()
                    );
                    if !already_waiting {
                        session.projection.lines.push(ChatLine::Status {
                            text: TurnStatus::WaitingForUser.key().into(),
                        });
                    }
                }
            }
            let _ = persist_index(&self.state);
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            return Err(err);
        }
        let root_id = self.root_session_id_for(session_id);
        if root_id != session_id {
            self.state.push_update(AgentUpdate::Session { id: root_id });
        }
        Ok(CardActionOutcome::CardResolved {
            card_id: card_id.to_owned(),
            resumed: true,
        })
    }
}
