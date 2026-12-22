//! Busy-Router FIFO follow-up enqueueing, attachment promotion, skill compilation, and `PromptTurn` assembly.

use std::sync::Arc;

use flowy_agent_core::{
    Engine, EnqueueOutcome, PendingRouterFollowup, PromptSubmission,
    PromptTurn, RunError, SessionRecord, SessionRole, TurnScope,
    types::MessageSource,
};

use crate::handle::guards::AuthorizedReadAttachments;
use crate::handle::observer::{self, persist_index};
use crate::handle::{
    AcceptedClaim, AgentRuntime, AgentUpdate, ChatLine, ResumedSubmission,
    append_submission_context_to_prompt, followup_display_text, lock,
    log_storage_io_error, now_ms, prepare_skill_prompt, work_events,
};

pub(super) struct BusyRouterFollowupInput<'a> {
    pub(super) engine: &'a Engine,
    pub(super) id: &'a str,
    pub(super) core_session: &'a SessionRecord,
    pub(super) text: &'a str,
    pub(super) submission: Option<u128>,
    pub(super) reply_to_object_id: Option<&'a str>,
    pub(super) effective_submission: Option<PromptSubmission>,
    pub(super) turn_scope: Option<TurnScope>,
}

pub(super) struct PromptAssemblyInput<'a> {
    pub(super) skills: crate::skill_tools::SkillSnapshot,
    pub(super) id: &'a str,
    pub(super) core_session: &'a SessionRecord,
    pub(super) text: &'a str,
    pub(super) effective_submission: Option<PromptSubmission>,
    pub(super) pending_claim: Option<&'a AcceptedClaim>,
    pub(super) resumed: Option<&'a mut ResumedSubmission>,
    pub(super) is_router_announcement: bool,
}

pub(super) struct AssembledTurnPrompt {
    pub(super) skills: crate::skill_tools::SkillSnapshot,
    pub(super) prepared_attachments:
        Option<crate::session_attachments::PreparedAttachmentPromotion>,
    pub(super) effective_submission: Option<PromptSubmission>,
    pub(super) prompt: PromptTurn,
    pub(super) active_skills: Vec<flowy_skills::SkillId>,
    pub(super) active_skill_ids: Vec<String>,
    pub(super) inherited_skills: Vec<flowy_agent_core::SkillInvocationRef>,
    pub(super) authorized_attachments: AuthorizedReadAttachments,
    pub(super) skip_push_user_line: bool,
    pub(super) skip_contract_evolve: bool,
    pub(super) preserve_turn_denial: bool,
    pub(super) preserve_tool_approval: bool,
    pub(super) force_reconfirm_tools: std::collections::BTreeSet<String>,
    pub(super) turn_dispatch_receipt_id: Option<String>,
    pub(super) turn_attribution: flowy_agent_core::SubmissionAttribution,
    pub(super) turn_id: String,
    pub(super) is_background_announcement: bool,
    pub(super) is_internal_event_turn: bool,
    pub(super) skip_auto_title: bool,
    pub(super) pre_resolved_contract: Option<crate::verify::BriefContract>,
    pub(super) user_display_text: String,
    pub(super) title_prompt: String,
}

impl AgentRuntime {
    pub(super) fn enqueue_busy_router_followup_locked(
        &self,
        input: BusyRouterFollowupInput<'_>,
    ) -> Result<String, &'static str> {
        let BusyRouterFollowupInput {
            engine,
            id,
            core_session,
            text,
            submission,
            reply_to_object_id,
            effective_submission,
            turn_scope,
        } = input;
        let state = &self.state;
        let id = id.to_owned();
        let sub_u128 = if let Some(sub) = submission {
            sub
        } else {
            let mut bytes = [0_u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
            u128::from_le_bytes(bytes)
        };
        let sub_id = format!("submission-{sub_u128:032x}");
        if core_session
            .pending_router_followups
            .iter()
            .any(|item| item.submission_id == sub_id)
        {
            return Ok(id);
        }
        if core_session.pending_router_followups.len()
            >= work_events::MAX_ROUTER_FOLLOWUPS
        {
            return Err("notice.router_queue_full");
        }
        let prepared_followup = effective_submission
            .map(|sub| {
                crate::session_attachments::prepare_submission_attachments(
                    &state.root,
                    &id,
                    sub,
                )
                .map_err(|error| {
                    log_storage_io_error(
                        "promote router followup attachments",
                        &state.root.join(
                            crate::session_attachments::SESSION_ATTACHMENTS_DIR,
                        ),
                        &error,
                    );
                    state.report_storage_error();
                    "notice.session_storage_failed"
                })
            })
            .transpose()?;
        let followup_text = followup_display_text(
            text,
            prepared_followup
                .as_ref()
                .map(crate::session_attachments::PreparedAttachmentPromotion::submission),
        );
        let outcome = engine
            .enqueue_router_followup(
                &id,
                PendingRouterFollowup {
                    submission_id: sub_id,
                    text: followup_text,
                    reply_to_object_id: reply_to_object_id.map(str::to_owned),
                    created_at_ms: now_ms(),
                    submission: prepared_followup
                        .as_ref()
                        .map(|p| p.submission().clone()),
                    turn_scope,
                },
                work_events::MAX_ROUTER_FOLLOWUPS,
            )
            .map_err(|error| match error {
                RunError::Storage(io_err) => {
                    log_storage_io_error(
                        "persist router follow-up",
                        &flowy_agent_core::SessionIndex::path(&state.root),
                        &io_err,
                    );
                    state.report_storage_error();
                    "notice.session_storage_failed"
                }
                _ => "notice.agent_failed",
            })?;
        match outcome {
            EnqueueOutcome::Duplicate => Ok(id),
            EnqueueOutcome::QueueFull => Err("notice.router_queue_full"),
            EnqueueOutcome::Enqueued => {
                if let Some(promo) = prepared_followup {
                    promo.commit();
                }
                {
                    let mut live = lock(&state.live);
                    if let Some(session) = live.get_mut(&id) {
                        session.updated_at = now_ms();
                    }
                }
                if persist_index(state).is_err() {
                    state.report_storage_error();
                }
                state.push_update(AgentUpdate::Session { id: id.clone() });
                Ok(id)
            }
        }
    }

    pub(super) fn assemble_turn_prompt(
        &self,
        input: PromptAssemblyInput<'_>,
    ) -> Result<AssembledTurnPrompt, &'static str> {
        let PromptAssemblyInput {
            skills,
            id,
            core_session,
            text,
            effective_submission,
            pending_claim,
            mut resumed,
            is_router_announcement,
        } = input;
        let state = &self.state;
        let is_resumed = resumed.is_some();
        let compiled_skill =
            prepare_skill_prompt(text, effective_submission.as_ref(), &skills)?;
        let attachment_owner =
            core_session.root_session_id.as_deref().unwrap_or(id);
        let prepared_attachments = effective_submission
            .map(|sub| {
                crate::session_attachments::prepare_submission_attachments(
                    &state.root,
                    attachment_owner,
                    sub,
                )
                .map_err(|error| {
                    log_storage_io_error(
                        "promote submission attachments",
                        &state.root.join(
                            crate::session_attachments::SESSION_ATTACHMENTS_DIR,
                        ),
                        &error,
                    );
                    state.report_storage_error();
                    "notice.session_storage_failed"
                })
            })
            .transpose()?;
        let effective_submission = prepared_attachments
            .as_ref()
            .map(|prepared| prepared.submission().clone());
        let mut prompt = compiled_skill.prompt;
        let active_skills = compiled_skill.active_skills;
        let active_skill_ids: Vec<String> = active_skills
            .iter()
            .map(|skill| {
                format!(
                    "{}/{}@{}",
                    skill.owner_handle, skill.slug, skill.version
                )
            })
            .collect();
        let inherited_skills = compiled_skill.inherited_skills;
        let has_override_prompt = resumed
            .as_ref()
            .and_then(|item| item.model_prompt_override.as_ref())
            .is_some();
        if !has_override_prompt && let Some(sub) = effective_submission.as_ref()
        {
            let knowledge_bodies = Arc::clone(&lock(&state.knowledge_bodies));
            append_submission_context_to_prompt(
                &mut prompt,
                &state.root,
                attachment_owner,
                sub,
                &knowledge_bodies,
            )?;
        }
        let authorized_attachments = AuthorizedReadAttachments::from_submission(
            &state.root,
            attachment_owner,
            effective_submission.as_ref(),
        );
        let prompt_source = resumed
            .as_ref()
            .map_or(MessageSource::User, |item| item.prompt_source.clone());
        let skip_push_user_line = resumed
            .as_ref()
            .is_some_and(|item| item.skip_push_user_line);
        let skip_contract_evolve = resumed
            .as_ref()
            .is_some_and(|item| item.skip_contract_evolve);
        let preserve_turn_denial = resumed
            .as_ref()
            .is_some_and(|item| item.preserve_turn_denial);
        let preserve_tool_approval = resumed
            .as_ref()
            .is_some_and(|item| item.preserve_tool_approval);
        let force_reconfirm_tools = resumed.as_mut().map_or_default(|item| {
            std::mem::take(&mut item.force_reconfirm_tools)
        });
        if let Some(override_model) = resumed
            .as_ref()
            .and_then(|item| item.model_prompt_override.clone())
        {
            let display = resumed
                .as_ref()
                .and_then(|item| item.display_text_override.clone())
                .or_else(|| Some(text.to_owned()));
            prompt = match &prompt_source {
                MessageSource::SystemEvent { event_kind } => {
                    PromptTurn::system_event(event_kind.clone(), override_model)
                }
                MessageSource::CardResume => {
                    PromptTurn::card_resume(override_model, display)
                }
                _ => PromptTurn {
                    approved_shell: None,
                    model: override_model,
                    display,
                    source: prompt_source.clone(),
                    dispatch_receipt_id: None,
                    attribution: None,
                    turn_id: None,
                    submission: None,
                    images: Vec::new(),
                    turn_scope: None,
                },
            };
        } else {
            if let Some(suffix) = resumed
                .as_ref()
                .and_then(|item| item.model_prompt_suffix.as_deref())
            {
                prompt.model.push_str(suffix);
            }
            prompt.source = prompt_source;
        }
        let turn_dispatch_receipt_id = pending_claim
            .as_ref()
            .map(|claim| claim.receipt_id.clone())
            .or_else(|| {
                resumed
                    .as_ref()
                    .and_then(|item| item.dispatch_receipt_id.clone())
            })
            .filter(|rid| !rid.trim().is_empty());
        prompt
            .dispatch_receipt_id
            .clone_from(&turn_dispatch_receipt_id);
        let mut turn_attribution = pending_claim
            .as_ref()
            .map_or_default(|claim| claim.attribution.clone());
        if turn_attribution.origin_message_id.is_none() {
            turn_attribution.origin_message_id = resumed
                .as_ref()
                .and_then(|item| item.origin_message_id.clone());
        }
        if turn_attribution.dispatch_identity.is_none() {
            turn_attribution.dispatch_identity = resumed
                .as_ref()
                .and_then(|item| item.dispatch_identity.clone());
        }
        if turn_attribution.receipt_id.is_none() {
            turn_attribution
                .receipt_id
                .clone_from(&turn_dispatch_receipt_id);
        }
        let turn_id = flowy_agent_core::generate_turn_id();
        prompt = prompt
            .with_attribution(turn_attribution.clone())
            .with_turn_id(&turn_id);
        if !matches!(prompt.source, MessageSource::SystemEvent { .. })
            && let Some(sub) = effective_submission.as_ref()
        {
            let images = crate::handle::extract_authorized_image_blocks(
                &state.root,
                attachment_owner,
                sub,
            );
            if !images.is_empty() {
                prompt = prompt.with_images(images);
            }
            if !matches!(prompt.source, MessageSource::CardResume) {
                prompt = prompt.with_submission(sub.clone());
            }
        }
        // Keep the continuation prompt internal, but render its answer just
        // as history restore does. Summary-only announcements remain hidden.
        let is_internal_event_turn = is_router_announcement
            || matches!(
                prompt.source,
                MessageSource::SystemEvent { .. } | MessageSource::CardResume
            );
        let is_background_announcement = is_router_announcement
            || matches!(&prompt.source, MessageSource::SystemEvent { event_kind } if event_kind != "goal_continuation");
        let skip_auto_title = core_session.role == SessionRole::Worker
            || is_internal_event_turn
            || !observer::allows_auto_title(state, id);
        let pre_resolved_contract =
            resumed.and_then(|item| item.contract.take());
        let user_display_text = prompt
            .display
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(text)
            .to_owned();
        let title_prompt =
            if is_resumed
                || observer::is_internal_control_line_text(&user_display_text)
            {
                lock(&state.live)
                    .get(id)
                    .and_then(|session| {
                        session.projection.lines.iter().find_map(|line| {
                            match line {
                        ChatLine::User { text, .. }
                            if !text.trim().is_empty()
                                && !observer::is_internal_control_line_text(
                                    text,
                                ) =>
                        {
                            Some(text.clone())
                        }
                        _ => None,
                    }
                        })
                    })
                    .unwrap_or_else(|| user_display_text.clone())
            } else {
                user_display_text.clone()
            };
        Ok(AssembledTurnPrompt {
            skills,
            prepared_attachments,
            effective_submission,
            prompt,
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
        })
    }
}
