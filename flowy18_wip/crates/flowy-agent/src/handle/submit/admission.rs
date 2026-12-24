//! Validate and deduplicate a submission while the caller holds dispatch.
//! A busy Router can accept a follow-up without starting another turn.

use std::ops::ControlFlow;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    AcceptanceQueue, Engine, PromptSubmission, SessionOrigin, SessionRecord,
    SessionRole, TurnScope, TurnState,
    types::{MessageSource, Role},
};

use super::{TargetedSubmitRequest, prompt_assembly::BusyRouterFollowupInput};
use crate::handle::guards::PreStagedWorkerProviders;
use crate::handle::observer::ensure_engine_session;
use crate::handle::{
    AcceptedClaim, AgentRuntime, RECEIPT_SUPERSEDED_ERR, ResumedSubmission,
    TurnStatus, contracts, lock, log_storage_io_error, sessions,
};

pub(super) struct AdmittedTurn<'a> {
    pub(super) engine: Arc<Engine>,
    pub(super) id: String,
    pub(super) core_session: SessionRecord,
    pub(super) submit_service_epoch: u64,
    pub(super) text: &'a str,
    pub(super) submission: Option<u128>,
    pub(super) effective_submission: Option<PromptSubmission>,
    pub(super) effective_turn_scope: Option<TurnScope>,
    pub(super) direct_user_raw_digest: Option<[u8; 32]>,
    pub(super) reply_to_object_id: Option<&'a str>,
    pub(super) pending_claim: Option<AcceptedClaim>,
    pub(super) resumed: Option<ResumedSubmission>,
    pub(super) pre_staged: Option<PreStagedWorkerProviders>,
    pub(super) is_router_announcement: bool,
    pub(super) is_card_resume: bool,
}

impl AgentRuntime {
    /// Break returns the session that already owns the submission or its queued follow-up.
    pub(super) fn admit_submission_locked<'a>(
        self: &Arc<Self>,
        req: TargetedSubmitRequest<'a>,
    ) -> Result<ControlFlow<String, AdmittedTurn<'a>>, &'static str> {
        let TargetedSubmitRequest {
            explicit_session_id,
            text,
            structured_submission,
            direct_user_raw_digest,
            submission,
            #[cfg(any(test, feature = "test-support"))]
            selection,
            pending_claim,
            reply_to_object_id,
            mut resumed,
            pre_staged,
            turn_scope,
            reserved_slot: _,
        } = req;
        let text = text.trim();
        let bypass_busy_queue =
            resumed.as_ref().is_some_and(|item| item.bypass_busy_queue);
        let effective_submission = structured_submission
            .or_else(|| {
                pending_claim
                    .as_ref()
                    .and_then(|claim| claim.structured_submission.clone())
            })
            .or_else(|| {
                resumed
                    .as_ref()
                    .and_then(|item| item.structured_submission.clone())
            });
        tracing::debug!(
            target: "flowy.prompt",
            stage = "AgentHandle::submit_message",
            chars = text.chars().count(),
            retry = submission.is_some(),
            structured = effective_submission.is_some(),
            "enter"
        );
        let is_empty = effective_submission
            .as_ref()
            .map_or_else(|| text.is_empty(), PromptSubmission::is_empty);
        if is_empty {
            return Err("notice.prompt_empty");
        }
        if self.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        // Re-verify receipt liveness inside `dispatch` so a concurrent
        // `cancel_task(TaskTarget::Receipt)` between `bind` and submit never
        // dispatches a cancelled prompt (closes Window A TOCTOU).
        if let Some(claim) = &pending_claim {
            let queue = AcceptanceQueue::new(state.root.clone());
            let still_owned = queue
                .get(&claim.receipt_id)
                .map_err(|_| "notice.session_storage_failed")?
                .is_some_and(|receipt| {
                    receipt.completed_at_ms.is_none()
                        && !receipt.dead
                        && !receipt.cancelled
                        && !receipt.quarantined
                        && receipt.lease.as_ref().is_some_and(|lease| {
                            lease.attempt_id == claim.attempt_id
                        })
                });
            if !still_owned {
                return Err(RECEIPT_SUPERSEDED_ERR);
            }
        }
        let engine = lock(&self.engine).clone().ok_or("notice.agent_failed")?;
        let is_router_announcement = resumed
            .as_ref()
            .is_some_and(|item| item.is_router_announcement);
        if let Some(sub) = submission {
            if bypass_busy_queue {
                let message_id = format!("submission-{sub:032x}");
                let committed = engine.with_sessions(|records| {
                    records.iter().find_map(|rec| {
                        rec.messages
                            .iter()
                            .any(|m| m.role == Role::User && m.id == message_id)
                            .then(|| rec.id.clone())
                    })
                });
                if let Some(session) = committed {
                    return Ok(ControlFlow::Break(session));
                }
            } else if let Some(session) = engine.submitted_session(sub) {
                return Ok(ControlFlow::Break(session));
            }
        }
        if let Some(sub) = submission {
            let expected_card_id = format!("disambig-submission-{sub:032x}");
            if let Some(existing_sid) =
                engine.sessions().into_iter().find_map(|rec| {
                    rec.pending_cards
                        .iter()
                        .any(|card| card.card_id() == expected_card_id)
                        .then_some(rec.id)
                })
            {
                return Ok(ControlFlow::Break(existing_sid));
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        if selection.is_some_and(|selection| {
            self.state.context_generation.load(Ordering::Acquire)
                != selection.generation
                || lock(&state.active).as_deref() != selection.active
        }) {
            return Err("notice.agent_busy");
        }
        let submit_service_epoch = self.service_epoch();
        if explicit_session_id.is_none()
            && lock(&state.active).is_none()
            && !self.can_send_new_session_route()
        {
            return Err("notice.route_identity_unverified");
        }
        let id = match explicit_session_id {
            Some(target_id) => {
                if !lock(&state.live).contains_key(target_id) {
                    return Err("notice.agent_failed");
                }
                target_id.to_owned()
            }
            None => self.ensure_active_session_locked()?,
        };
        if let Err(error) = ensure_engine_session(&engine, &id) {
            log_storage_io_error(
                "ensure structured session",
                &flowy_agent_core::SessionIndex::path(&state.root),
                &error,
            );
            state.report_storage_error();
        }
        let core_session = engine.session(&id).ok_or("notice.agent_failed")?;
        if core_session.role == SessionRole::Router
            && self.is_session_archived(&id)
        {
            return Err("notice.target_archived");
        }
        let _ = self.ensure_session_route_allowed(&id)?;
        // Re-verify queued follow-up liveness and durable scope inside
        // `dispatch` so a concurrent cancel/pull-back, moved folder, revoked
        // permission, or missing legacy scope never dispatches unsafely.
        let verified_followup_scope = if let Some(expected_id) = resumed
            .as_ref()
            .and_then(|item| item.expected_pending_followup_id.as_deref())
        {
            let Some(matched) = core_session
                .pending_router_followups
                .iter()
                .find(|item| item.submission_id == expected_id)
            else {
                return Err(RECEIPT_SUPERSEDED_ERR);
            };
            Some(
                sessions::verify_followup_turn_scope(matched)
                    .map_err(contracts::FollowupScopeBlockReason::notice_key)?,
            )
        } else {
            None
        };
        let is_card_resume = resumed.as_ref().is_some_and(|item| {
            matches!(item.prompt_source, MessageSource::CardResume)
                || item.contract.is_some()
        });
        let is_system_event = resumed.as_ref().is_some_and(|item| {
            matches!(item.prompt_source, MessageSource::SystemEvent { .. })
        });
        let effective_turn_scope = if let Some(scope) = verified_followup_scope
        {
            Some(scope)
        } else if let Some(scope) = turn_scope.or_else(|| {
            resumed.as_mut().and_then(|item| item.turn_scope.take())
        }) {
            Some(
                sessions::validate_turn_scope(&scope)
                    .map_err(contracts::FollowupScopeBlockReason::notice_key)?,
            )
        } else if core_session.role == SessionRole::Router
            && !is_router_announcement
            && !is_card_resume
            && !is_system_event
        {
            match (&core_session.origin, &core_session.workspace) {
                (SessionOrigin::Home, _) => Some(TurnScope::home()),
                (SessionOrigin::Project { project_id }, Some(ws)) => {
                    let safe =
                        sessions::validate_bound_workspace_dir(&ws.root)?;
                    Some(TurnScope::project(project_id.clone(), safe))
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(scope) = effective_turn_scope.as_ref() {
            // This turn owns its already verified scope; a stale directory
            // bound to the shared Router window must not block it.
            sessions::validate_turn_scope(scope)
                .map_err(contracts::FollowupScopeBlockReason::notice_key)?;
        } else {
            self.validate_session_workspace_by_record(&id, &core_session)?;
        }
        if let Some(expected_ver) =
            pending_claim.as_ref().and_then(|c| c.expected_task_version)
        {
            let cur_ver = core_session.current_task_version();
            if cur_ver > 0 && expected_ver < cur_ver {
                return Err(RECEIPT_SUPERSEDED_ERR);
            }
        }
        if !is_card_resume
            && core_session.role != SessionRole::Router
            && (!core_session.pending_cards.is_empty()
                || core_session.status == TurnState::WaitingForUser
                || lock(&state.live).get(&id).is_some_and(|session| {
                    session.status == TurnStatus::WaitingForUser
                }))
        {
            return Err("notice.card_pending");
        }
        self.settle_finishing_fence(&engine, &id);
        let target_busy = lock(&state.live)
            .get(&id)
            .is_some_and(|session| session.status.is_busy())
            || engine.is_active(&id);
        if core_session.role == SessionRole::Router
            && target_busy
            && !bypass_busy_queue
            && pending_claim.is_none()
        {
            return self
                .enqueue_busy_router_followup_locked(BusyRouterFollowupInput {
                    engine: &engine,
                    id: &id,
                    core_session: &core_session,
                    text,
                    submission,
                    reply_to_object_id,
                    effective_submission,
                    turn_scope: effective_turn_scope,
                })
                .map(ControlFlow::Break);
        }
        if target_busy
            || (pending_claim.is_some()
                && core_session.role != SessionRole::Router
                && self.in_flight_work_count() >= self.max_concurrent_works())
        {
            return Err("notice.agent_busy");
        }
        Ok(ControlFlow::Continue(AdmittedTurn {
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
            pending_claim,
            resumed,
            pre_staged,
            is_router_announcement,
            is_card_resume,
        }))
    }
}
