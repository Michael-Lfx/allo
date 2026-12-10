//! Interactive `PendingCard` resolution state machine for Disambiguation and `ToolApproval` cards.

use flowy_agent_core::SessionRole;

use super::resume_planner::{CardResumeSpec, build_disambig_resume_plan};
use crate::handle::approval_gate::DenialRollback;
use crate::handle::{
    AgentHandle, AgentUpdate, ApprovedToolGrant, BTreeSet, CardActionOutcome,
    CardSelection, ChatLine, MessageSource, PendingCard, ResumedSubmission,
    TurnState, TurnStatus, lock, now_ms, persist_index,
};

impl AgentHandle {
    pub(super) fn resolve_card_action(
        &self,
        session_id: &str,
        card_id: &str,
        selection: CardSelection,
    ) -> Result<CardActionOutcome, &'static str> {
        let mut pre_staged = matches!(
            selection,
            CardSelection::ApproveTool { .. }
                | CardSelection::Disambiguate { .. }
        )
        .then(|| self.inner.pre_stage_worker_providers(Some(session_id)))
        .flatten();
        let _dispatch = lock(&self.inner.state.dispatch);
        if self.is_initializing() {
            return Err("library.loading");
        }
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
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
                let plan = build_disambig_resume_plan(
                    &engine,
                    &record,
                    disambig_card,
                    &object_ids,
                    card_origin,
                    None,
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
                let is_provider_card =
                    !matches!(tool_name.as_str(), "bash" | "powershell");
                if !is_provider_card {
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
                    let resume_prompt = format!(
                        "[ToolApproved] 用户已批准执行 `{tool_name}`（命令预览：`{command_preview}`）。请使用与上次完全一致的参数继续完成该操作。"
                    );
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
                            sess.projection.lines.retain(|line| {
                                !matches!(
                                    line,
                                    ChatLine::Status { text }
                                        if text == TurnStatus::WaitingForUser.key()
                                )
                            });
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
