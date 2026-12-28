//! Interactive `PendingCard` resolution state machine for `Disambiguation`, `ToolApproval`, and `ScopeConfirm` cards.

use flowy_agent_core::SessionRole;
use flowy_agent_store::ActionReversibility;

use super::resume_planner::{
    CardResumeSpec, DisambigResumeAuthority, build_disambig_resume_plan,
};
use crate::handle::approval_gate::DenialRollback;
use crate::handle::guards::{
    burn_scope_ticket, consume_scope_ticket,
    verify_scope_confirm_targets_unchanged,
};
use crate::handle::{
    AgentHandle, AgentUpdate, ApprovedToolGrant, BTreeSet, CardActionOutcome,
    CardSelection, ChatLine, MessageSource, PendingCard, ResumedSubmission,
    TurnState, TurnStatus, lock, now_ms, persist_index,
};

const SHELL_RESUME: &str = "[ToolApproved] 主机将按已批准的原参数执行一次命令。请根据执行结果继续，不要重复执行。";

fn approved_host_call(
    cwd: &std::path::Path,
    messages: &[flowy_agent_core::Message],
    tool: &str,
    expected: &str,
) -> Option<flowy_agent_core::ApprovedShellCall> {
    use flowy_agent_core::{ContentBlock, Role};
    // Only the parked call in this turn can be resumed. Never execute a
    // truncated preview or search unrelated turns for a similar command.
    let mut prompts =
        messages.iter().enumerate().rev().filter(|(_, message)| {
            message.role == Role::User
                && !matches!(message.source, MessageSource::Tool { .. })
        });
    let (start, prompt) = prompts.next()?;
    let turn = &messages[start + 1..];
    let blocks = || {
        turn.iter()
            .rev()
            .flat_map(|message| message.content.iter().rev())
    };
    let blocked = blocks().find_map(|block| match block {
        ContentBlock::ToolResult {
            tool_call_id,
            content,
            ..
        } if content
            .iter()
            .filter_map(ContentBlock::as_text)
            .any(|text| {
                text.starts_with("TOOL_APPROVAL_REQUIRED: awaiting explicit")
            }) =>
        {
            Some(tool_call_id)
        }
        _ => None,
    })?;
    let raw = blocks().find_map(|block| match block {
        ContentBlock::ToolCall {
            id,
            name,
            arguments,
        } if id == blocked && name == tool => Some(arguments),
        _ => None,
    })?;
    let arguments = serde_json::from_str(raw).ok()?;
    let hash = if tool == crate::handle::guards::TRASH {
        crate::handle::guards::trash_hash(cwd, &arguments)?
    } else {
        crate::handle::guards::canonical_tool_args_hash(tool, &arguments)
    };
    if hash != expected {
        return None;
    }
    // Consecutive approved calls share the initial staging directory. Older
    // resume messages used separate directories, so stop at a legacy resume.
    let output_submission = std::iter::once(prompt)
        .chain(prompts.map(|(_, message)| message))
        .find(|message| {
            message.source != MessageSource::CardResume
                || message.content.first().and_then(ContentBlock::as_text)
                    != Some(SHELL_RESUME)
        })
        .and_then(|message| message.id.strip_prefix("submission-"))
        .and_then(|id| u128::from_str_radix(id, 16).ok());
    Some(flowy_agent_core::ApprovedShellCall {
        tool_name: tool.to_owned(),
        arguments,
        output_submission,
    })
}

impl AgentHandle {
    pub(super) fn resolve_card_action(
        &self,
        session_id: &str,
        card_id: &str,
        selection: CardSelection,
    ) -> Result<CardActionOutcome, &'static str> {
        if matches!(
            &selection,
            CardSelection::ApproveTool { .. }
                | CardSelection::ApproveScope { .. }
                | CardSelection::Disambiguate { .. }
        ) && !self.inner.can_execute_target(Some(session_id))
        {
            return Err("notice.history_outside_chat");
        }
        let mut pre_staged = match &selection {
            CardSelection::ApproveTool { args_hash } => {
                let skills = self
                    .inner
                    .state
                    .approvals
                    .pending_provider_approval(session_id, args_hash)
                    .map_or_else(Vec::new, |binding| binding.active_skill_ids);
                self.inner.pre_stage_worker_providers_with_skills(
                    Some(session_id),
                    skills,
                )
            }
            CardSelection::Disambiguate { .. }
            | CardSelection::ApproveScope { .. } => {
                self.inner.pre_stage_worker_providers(Some(session_id))
            }
            _ => None,
        };
        let _dispatch = lock(&self.inner.state.dispatch);
        if self.is_initializing() {
            return Err("library.loading");
        }
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        self.inner.ensure_session_route_allowed(session_id)?;
        let record = engine.session(session_id).ok_or("notice.agent_failed")?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Err("notice.card_not_found");
        }
        let Some(card) = record
            .pending_cards
            .iter()
            .find(|item| item.card_id() == card_id)
            .cloned()
        else {
            return Err("notice.card_not_found");
        };
        if record.role != SessionRole::Router {
            self.inner.settle_finishing_fence(&engine, session_id);
            let awaiting_this_card = record.status
                == flowy_agent_core::TurnState::WaitingForUser
                && record
                    .pending_cards
                    .iter()
                    .any(|item| item.card_id() == card_id);
            if awaiting_this_card {
                // Engine already parked for this card; live may still show
                // Running while the fence is microseconds from release. Wait
                // for either live-busy lag or an active fence before deciding.
                let live_busy = lock(&self.inner.state.live)
                    .get(session_id)
                    .is_some_and(|session| session.status.is_busy());
                if live_busy || engine.is_active(session_id) {
                    let _ = engine.wait_until_idle(
                        session_id,
                        std::time::Duration::from_millis(200),
                    );
                }
                let fence_active = engine.is_active(session_id);
                let live_busy = lock(&self.inner.state.live)
                    .get(session_id)
                    .is_some_and(|session| session.status.is_busy());
                if fence_active {
                    tracing::warn!(
                        target: "flowy.agent.card",
                        session_id = %session_id,
                        card_id = %card_id,
                        status = ?record.status,
                        live_busy,
                        "resolve_card_action rejected: fence still active"
                    );
                    return Err("notice.agent_busy");
                }
                if live_busy {
                    // Prefer engine WaitingForUser over a lagging live Busy.
                    tracing::debug!(
                        target: "flowy.agent.card",
                        session_id = %session_id,
                        card_id = %card_id,
                        "resolve_card_action: ignoring live busy lag under WaitingForUser"
                    );
                }
            } else if self.inner.is_session_busy_or_active(session_id) {
                tracing::warn!(
                    target: "flowy.agent.card",
                    session_id = %session_id,
                    card_id = %card_id,
                    status = ?record.status,
                    "resolve_card_action rejected: session still busy"
                );
                return Err("notice.agent_busy");
            }
        }
        let card_origin = engine.card_origin_message_id(session_id, card_id);
        let resume_identity = Some(format!("resume:{card_id}"));
        match (card, selection) {
            (
                ref disambig_card @ PendingCard::Disambiguation { .. },
                CardSelection::Disambiguate { object_ids },
            ) => {
                let trusted_turn_scope =
                    crate::handle::router::space_state::recover_card_resume_turn_scope(
                        &self.inner.state.root,
                        &record,
                        card_origin.as_deref(),
                    )?;
                let plan = build_disambig_resume_plan(
                    &engine,
                    &self.inner.state.root,
                    &record,
                    disambig_card,
                    &object_ids,
                    card_origin,
                    DisambigResumeAuthority {
                        previous_contract_override: None,
                        trusted_turn_scope: trusted_turn_scope.as_ref(),
                    },
                )?;
                let removed_card = engine
                    .begin_card_resolution_with_lock(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        plan.updated_contract,
                        object_ids,
                        plan.scoped_target_lock.clone(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                self.inner.resume_after_card_resolution(CardResumeSpec {
                    engine: &engine,
                    session_id,
                    card_id,
                    removed_card,
                    previous_contract: plan.previous_contract,
                    visible_prompt: &plan.visible_prompt,
                    resumed: plan.resumed,
                    approval_grant: None,
                    restored_pending_binding: None,
                    denial_rollback: DenialRollback::Unchanged,
                })
            }
            (
                PendingCard::ToolApproval {
                    tool_name,
                    args_hash: expected_hash,
                    command_preview,
                    ..
                },
                CardSelection::ApproveTool { args_hash },
            ) => {
                if args_hash != expected_hash {
                    return Err("notice.approval_hash_mismatch");
                }
                let is_provider_card = !matches!(
                    tool_name.as_str(),
                    "bash" | "powershell" | crate::handle::guards::TRASH
                );
                if !is_provider_card {
                    let approved_shell = approved_host_call(
                        &self.inner.resolve_session_cwd(session_id, &record),
                        &record.messages,
                        &tool_name,
                        &args_hash,
                    )
                    .ok_or("notice.approval_hash_mismatch")?;
                    let removed_card = engine
                        .begin_card_resolution(
                            session_id,
                            card_id,
                            TurnState::Idle,
                            None,
                            Vec::new(),
                        )
                        .map_err(|_| {
                            self.inner.state.report_storage_error();
                            "notice.session_storage_failed"
                        })?
                        .ok_or("notice.card_not_found")?;
                    let grant = ApprovedToolGrant::host(
                        tool_name.clone(),
                        args_hash.clone(),
                    );
                    self.inner
                        .state
                        .approvals
                        .grant_tool_call(session_id, grant.clone());
                    let resume_prompt = SHELL_RESUME.to_owned();
                    return self.inner.resume_after_card_resolution(
                        CardResumeSpec {
                            engine: &engine,
                            session_id,
                            card_id,
                            removed_card,
                            previous_contract: None,
                            visible_prompt: &resume_prompt,
                            resumed: ResumedSubmission {
                                skip_contract_evolve: true,
                                model_prompt_override: Some(
                                    resume_prompt.clone(),
                                ),
                                display_text_override: Some(String::new()),
                                skip_push_user_line: true,
                                approved_shell: Some(approved_shell),
                                preserve_tool_approval: true,
                                prompt_source: MessageSource::CardResume,
                                bypass_busy_queue: true,
                                origin_message_id: card_origin,
                                dispatch_identity: resume_identity,
                                pre_staged,
                                ..ResumedSubmission::default()
                            },
                            approval_grant: Some(grant),
                            restored_pending_binding: None,
                            denial_rollback: DenialRollback::Unchanged,
                        },
                    );
                }

                let binding_check = self.verify_provider_approval_binding(
                    session_id,
                    &record,
                    &tool_name,
                    &args_hash,
                    &mut pre_staged,
                );
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let removed_pending = self
                    .inner
                    .state
                    .approvals
                    .take_pending_provider_approval(session_id, &args_hash);

                match binding_check {
                    Ok(binding) => {
                        let grant = ApprovedToolGrant::provider(
                            tool_name.clone(),
                            args_hash.clone(),
                            binding.clone(),
                        );
                        self.inner
                            .state
                            .approvals
                            .grant_tool_call(session_id, grant.clone());
                        let resume_prompt = format!(
                            "[ToolApproved] 用户已批准执行 `{tool_name}`（命令预览：`{command_preview}`）。请使用与上次完全一致的参数继续完成该操作。"
                        );
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval: true,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    pre_staged,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant: Some(grant),
                                restored_pending_binding: Some((
                                    session_id.to_owned(),
                                    args_hash,
                                    binding,
                                )),
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                    Err(stale_reason) => {
                        let mut force_reconfirm_tools = BTreeSet::new();
                        force_reconfirm_tools.insert(tool_name.clone());
                        let resume_prompt = format!(
                            "[ApprovalInvalidated] 先前对扩展工具 `{tool_name}` 的批准已失效（{stale_reason}），本次未授予执行权限。严禁假设用户已批准；如仍需执行，请重新发现当前工具并发起调用以请求用户再次确认。"
                        );
                        let restored_pending_binding = removed_pending
                            .map(|b| (session_id.to_owned(), args_hash, b));
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval: false,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    force_reconfirm_tools,
                                    pre_staged,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant: None,
                                restored_pending_binding,
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                }
            }
            (
                PendingCard::ToolApproval {
                    tool_name,
                    args_hash,
                    command_preview,
                    ..
                },
                CardSelection::DenyTool { reason },
            ) => {
                let deny_reason = reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("user denied tool execution")
                    .to_owned();
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let removed_pending = self
                    .inner
                    .state
                    .approvals
                    .take_pending_provider_approval(session_id, &args_hash);
                let restored_pending_binding = removed_pending
                    .map(|b| (session_id.to_owned(), args_hash, b));
                let previous_denial = self
                    .inner
                    .state
                    .approvals
                    .record_denied_turn(session_id, deny_reason.clone());
                let deny_prompt = format!(
                    "[UserDenied] 用户已拒绝执行 `{tool_name}`（`{command_preview}`；原因：{deny_reason}）。严禁使用任何等价写命令或替代工具绕过此拒绝，请直接向用户确认已停止该操作。"
                );
                self.inner.resume_after_card_resolution(CardResumeSpec {
                    engine: &engine,
                    session_id,
                    card_id,
                    removed_card,
                    previous_contract: None,
                    visible_prompt: &deny_prompt,
                    resumed: ResumedSubmission {
                        skip_contract_evolve: true,
                        model_prompt_override: Some(deny_prompt.clone()),
                        display_text_override: Some(String::new()),
                        skip_push_user_line: true,
                        preserve_turn_denial: true,
                        prompt_source: MessageSource::CardResume,
                        bypass_busy_queue: true,
                        origin_message_id: card_origin,
                        dispatch_identity: resume_identity,
                        ..ResumedSubmission::default()
                    },
                    approval_grant: None,
                    restored_pending_binding,
                    denial_rollback: DenialRollback::Restore(previous_denial),
                })
            }
            (
                PendingCard::ScopeConfirm {
                    ticket_id: expected_ticket_id,
                    tool_name,
                    root_dir,
                    summary,
                    reversibility,
                    targets,
                    args_hash,
                    allowed_write_targets,
                    ..
                },
                CardSelection::ApproveScope { ticket_id },
            ) => {
                if ticket_id != expected_ticket_id {
                    return Err("notice.card_selection_invalid");
                }
                // Pre-check workspace validity, Worker slot capacity, and
                // workspace lock contention (both narrow TargetFiles and
                // DirectoryExclusive) BEFORE removing the card or consuming
                // the single-use monotonic ticket so transient busy errors
                // never burn a valid ticket.
                self.inner.validate_session_workspace_by_record(
                    session_id, &record,
                )?;
                if record.role == SessionRole::Worker
                    && (self.inner.in_flight_work_count()
                        >= self.inner.max_concurrent_works()
                        || self.inner.state.work_pool.active_slot_count()
                            >= self
                                .inner
                                .state
                                .work_pool
                                .effective_concurrency_limit(
                                    self.inner.max_concurrent_works(),
                                ))
                {
                    return Err("notice.agent_busy");
                }
                let current_cwd =
                    self.inner.resolve_session_cwd(session_id, &record);
                let root_path = std::path::Path::new(&root_dir);
                let external =
                    crate::handle::lock(&self.inner.state.external_tickets)
                        .get(&ticket_id)
                        .is_some_and(|(worker, workspace, parent)| {
                            worker == session_id
                                && *workspace
                                    == crate::handle::guards::normalize_cwd_key(
                                        &current_cwd,
                                    )
                                && *parent
                                    == crate::handle::guards::normalize_cwd_key(
                                        root_path,
                                    )
                        });
                let expanded_write_targets: Vec<String> = if external {
                    allowed_write_targets
                } else if allowed_write_targets.is_empty() {
                    Vec::new()
                } else {
                    let mut merged: BTreeSet<String> =
                        allowed_write_targets.into_iter().collect();
                    for target in &targets {
                        merged.insert(target.relative_path.clone());
                    }
                    merged.into_iter().collect()
                };
                if let Some(access_mode) =
                    self.inner.session_access_mode(session_id)
                {
                    let next_scope =
                        self.inner.workspace_lock_scope_for_session(
                            session_id,
                            &current_cwd,
                            &expanded_write_targets,
                        );
                    self.inner.settle_finishing_workspace_lease(
                        &engine,
                        &current_cwd,
                        access_mode,
                        &next_scope,
                    );
                    if self.inner.state.workspace_locks.is_locked_for_scope(
                        &current_cwd,
                        access_mode,
                        &next_scope,
                    ) {
                        return Err("notice.agent_busy");
                    }
                }
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                crate::handle::lock(&self.inner.state.external_tickets)
                    .remove(&ticket_id);
                let root_unchanged = external
                    || crate::handle::guards::normalize_cwd_key(root_path)
                        == crate::handle::guards::normalize_cwd_key(
                            &current_cwd,
                        );
                let validation = if !root_unchanged {
                    burn_scope_ticket(&self.inner.state, &ticket_id);
                    Err("session workspace root changed during approval wait"
                        .to_owned())
                } else if let Err(drift_reason) =
                    verify_scope_confirm_targets_unchanged(root_path, &targets)
                {
                    burn_scope_ticket(&self.inner.state, &ticket_id);
                    Err(drift_reason)
                } else {
                    consume_scope_ticket(&self.inner.state, &ticket_id)
                        .map_err(str::to_owned)
                };
                match validation {
                    Ok(()) => {
                        let needs_irreversible_grant = external
                            || reversibility
                                == ActionReversibility::IrreversibleLocal;
                        let approval_grant =
                            needs_irreversible_grant.then(|| {
                                let grant = ApprovedToolGrant::host(
                                    tool_name.clone(),
                                    args_hash.clone(),
                                );
                                self.inner
                                    .state
                                    .approvals
                                    .grant_tool_call(session_id, grant.clone());
                                grant
                            });
                        let target_list = targets
                            .iter()
                            .map(|t| t.relative_path.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        let resume_prompt = format!(
                            "[ScopeApproved] 用户已批准扩展写入范围执行 `{tool_name}`（目标：`{target_list}`；摘要：{summary}）。请使用与上次一致的参数继续完成该操作。"
                        );
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval:
                                        needs_irreversible_grant,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    pre_staged,
                                    scoped_write_targets:
                                        expanded_write_targets,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant,
                                restored_pending_binding: None,
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                    Err(invalid_reason) => {
                        let resume_prompt = format!(
                            "[ScopeApprovalInvalidated] 先前对 `{tool_name}` 的作用域授权票据已失效（{invalid_reason}），本次未授予写入权限。严禁继续覆盖或写入该文件，请先重新读取最新文件状态或向用户说明情况。"
                        );
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval: false,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    pre_staged,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant: None,
                                restored_pending_binding: None,
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                }
            }
            (
                PendingCard::ScopeConfirm {
                    ticket_id: expected_ticket_id,
                    tool_name,
                    summary,
                    ..
                },
                CardSelection::DenyScope { ticket_id, reason },
            ) => {
                if ticket_id != expected_ticket_id {
                    return Err("notice.card_selection_invalid");
                }
                let deny_reason = reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("user denied write scope expansion")
                    .to_owned();
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                burn_scope_ticket(&self.inner.state, &ticket_id);
                let previous_denial = self
                    .inner
                    .state
                    .approvals
                    .record_denied_turn(session_id, deny_reason.clone());
                let deny_prompt = format!(
                    "[UserDenied] 用户已拒绝扩展写入范围执行 `{tool_name}`（{summary}；原因：{deny_reason}）。严禁使用任何等价写命令或替代工具绕过此拒绝，请直接向用户确认已停止该操作。"
                );
                self.inner.resume_after_card_resolution(CardResumeSpec {
                    engine: &engine,
                    session_id,
                    card_id,
                    removed_card,
                    previous_contract: None,
                    visible_prompt: &deny_prompt,
                    resumed: ResumedSubmission {
                        skip_contract_evolve: true,
                        model_prompt_override: Some(deny_prompt.clone()),
                        display_text_override: Some(String::new()),
                        skip_push_user_line: true,
                        preserve_turn_denial: true,
                        prompt_source: MessageSource::CardResume,
                        bypass_busy_queue: true,
                        origin_message_id: card_origin,
                        dispatch_identity: resume_identity,
                        ..ResumedSubmission::default()
                    },
                    approval_grant: None,
                    restored_pending_binding: None,
                    denial_rollback: DenialRollback::Restore(previous_denial),
                })
            }
            (
                PendingCard::Disambiguation { .. },
                CardSelection::DenyTool { .. },
            ) => {
                engine
                    .dismiss_pending_card(
                        session_id,
                        card_id,
                        TurnState::Stopped,
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let has_remaining = engine
                    .with_session(session_id, |rec| {
                        !rec.pending_cards.is_empty()
                    })
                    .unwrap_or(false);
                {
                    let mut live = lock(&self.inner.state.live);
                    if let Some(sess) = live.get_mut(session_id) {
                        if !has_remaining && !sess.status.is_busy() {
                            sess.status = TurnStatus::Stopped;
                            sess.turn_started_at = None;
                            let before = sess.projection.lines.len();
                            sess.projection.lines.retain(|line| {
                                !matches!(
                                    line,
                                    ChatLine::Status { text }
                                        if text == TurnStatus::WaitingForUser.key()
                                )
                            });
                            if sess.projection.lines.len() != before {
                                sess.projection.mark_structural_mutation();
                            }
                        }
                        sess.updated_at = now_ms();
                    }
                }
                if persist_index(&self.inner.state).is_err() {
                    self.inner.state.report_storage_error();
                }
                let root_id = self.root_session_id(session_id);
                self.inner
                    .state
                    .push_update(AgentUpdate::Session { id: root_id });
                self.inner.state.push_update(AgentUpdate::Sessions);
                Ok(CardActionOutcome::CardResolved {
                    card_id: card_id.to_owned(),
                    resumed: false,
                })
            }
            _ => Err("notice.card_selection_invalid"),
        }
    }
}
