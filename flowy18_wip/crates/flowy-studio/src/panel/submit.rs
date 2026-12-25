mod composer_queue;
mod submission_dispatch;

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use flowy_agent::{
    AgentWorkspace, AttachmentReference, PromptSubmission, SessionRole,
    SkillInvocationRef, StopTarget, TaskTarget, TurnStatus,
};
use flowy_ui::InputContent;
use gpui::{Context, Window};

use super::{PendingComposerInput, StudioEvent, StudioPanel, StudioSurface};
use composer_queue::{self as cq, PullBackAttempt};
use submission_dispatch::{
    self as sd, LegacyHandoffOutcome, PromptSubmissionPlan, RouterCommitEffects,
};

impl StudioPanel {
    pub(super) fn sync_quote_session(&mut self) {
        if self.work_stage.is_active() {
            return;
        }
        cq::sync_session_quote(
            self.agent.active_session_id(),
            &mut self.quote_session,
            &mut self.active_quote,
            &mut self.draft_quotes,
        );
    }

    pub(crate) fn invalidate_submission(&mut self, cx: &mut Context<'_, Self>) {
        self.submission_generation = self.submission_generation.wrapping_add(1);
        self.submission_pending = false;
        self.submission_stop = None;
        self.submission = None;
        let _ = self
            .composer
            .update(cx, |c, _| c.discard_submit_transaction());
        self.refresh_working(cx);
    }

    /// Whether the composer should allow submitting immediately (or queueing
    /// during cold-start catalog loading) rather than showing the model-setup
    /// amber warning state.
    #[must_use]
    pub(crate) fn can_submit_prompt(&self) -> bool {
        self.cloud_ready
            || self.catalog_loading
            || !self.agent.requires_cloud_ready()
    }

    /// Binds (or clears) the pending draft local workspace folder for lazily
    /// created Router sessions without touching the user's typed prompt draft.
    pub(crate) fn apply_draft_workspace(&mut self, root: Option<PathBuf>) {
        sd::bind_draft_workspace(&mut self.draft_workspace, &self.agent, root);
    }

    #[cfg(test)]
    pub(crate) fn set_active_quote(
        &mut self,
        role: crate::quote::QuoteRole,
        raw_text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(quote) = cq::build_plain_quote(role, raw_text) {
            self.active_quote = Some(quote);
            self.quote_session = self.agent.active_session_id();
            cx.notify();
        }
    }

    pub(crate) fn request_save_message_as_memory(
        &self,
        message_id: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) {
        let verified = if self.work_stage.is_active() {
            None
        } else if let (Some(session_id), Some(mid)) = (
            self.agent.active_session_id().as_deref(),
            message_id.filter(|id| !id.trim().is_empty()),
        ) {
            self.agent.verify_direct_user_message(session_id, mid)
        } else {
            None
        };
        cx.emit(StudioEvent::SaveMessageAsMemory(verified));
    }

    pub(crate) fn set_active_quote_from_message(
        &mut self,
        msg: &crate::feed::QuoteMessage,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(quote) = cq::build_message_quote(msg) {
            self.active_quote = Some(quote);
            self.quote_session = self.agent.active_session_id();
            cx.notify();
        }
    }

    fn draft_workspace(&self) -> Option<AgentWorkspace> {
        self.draft_workspace
            .as_ref()
            .map(|root| AgentWorkspace::for_root(root.clone()))
            .or_else(|| self.agent.active_workspace())
    }

    /// Arms explicit composer revision targeting an owned child Worker from
    /// a background task row without relying on free-text target guessing.
    /// Enforces the unified live [`crate::work_stage::WorkCapabilities`] gate
    /// so `NeedsVerification`, cross-root, or non-revisable works fail closed.
    pub(crate) fn begin_work_revision(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        let caps = crate::work_stage::evaluate_work_capabilities(
            &self.agent,
            root_session_id,
            work_id,
            &self.visible_receipts,
        );
        if !caps.can_revise {
            self.emit_notice(
                Some(
                    caps.blocked_reason.unwrap_or("notice.work_action_blocked"),
                ),
                cx,
            );
            return;
        }
        self.open_work_in_main_stage(root_session_id, work_id, title, cx);
    }

    pub(super) fn arm_revision(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        title: &str,
    ) {
        self.revision_target = Some(cq::build_revision_target(
            root_session_id,
            work_id,
            title,
            self.t("chat.bg_task_fallback"),
        ));
    }

    /// Hands off from a retired legacy `Standard` session into a fresh
    /// `Router` conversation, reusing the legacy session's bound workspace
    /// directory (failing closed without corrupting state when that directory
    /// is missing/unavailable) and preserving the user's typed draft text.
    pub fn continue_legacy_in_new_chat(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Result<String, &'static str> {
        let draft_text = self.prompt_text(cx);
        let outcome = sd::create_legacy_handoff_session(
            &self.agent,
            &mut self.workspace_availability,
        )
        .map_err(|err| {
            if err.emit_notice {
                self.emit_notice(Some(err.key), cx);
            }
            err.key
        })?;
        let (legacy_id, new_router_id) = match outcome {
            LegacyHandoffOutcome::AlreadyRouter(id) => return Ok(id),
            LegacyHandoffOutcome::Created {
                legacy_id,
                new_router_id,
            } => (legacy_id, new_router_id),
        };

        self.drafts.remove(&legacy_id);
        self.draft_quotes.remove(&legacy_id);
        self.active_quote = None;
        self.quote_session = Some(new_router_id.clone());
        self.revision_target = None;
        self.pending_card_focus = None;
        self.pending_card_scroll_target = None;
        self.pending_card_focus_target = None;
        self.stale_attention_notice = None;
        self.close_all_popovers();
        self.close_board_drawer_state(cx);
        self.reset_drawer(cx);
        self.invalidate_submission(cx);
        self.draft_workspace = None;
        self.session_opened_by_user = true;
        self.surface = StudioSurface::Chat;
        sd::sync_composer_for_handoff(&self.composer, &new_router_id, cx);
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.set_prompt_text(draft_text, cx);
        self.sync_receipts();
        self.refresh_active_workspace_availability();
        self.refresh_chat(cx);
        self.refresh_board_snapshot(cx);
        self.refresh_trace_cache(cx);
        self.refresh_mention_threads();
        self.emit_notice(None, cx);
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
        Ok(new_router_id)
    }

    fn query_goal_progress(&mut self, cx: &mut Context<'_, Self>) {
        let agent = self.agent.clone();
        let root = agent.active_session_id();
        let generation = agent.context_generation();
        let epoch = agent.service_epoch();
        let sequence = self.progress_sequence;
        let workspace = self.draft_workspace();
        self.set_prompt_text("", cx);
        let job = cx.background_executor().spawn(async move {
            let result = agent.goal_progress(workspace.as_ref());
            (workspace, result)
        });
        cx.spawn(async move |weak, cx| {
            let (workspace, (notice, wake)) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.progress_sequence != sequence
                    || panel.agent.service_epoch() != epoch
                    || panel.agent.context_generation() != generation
                    || panel.agent.active_session_id() != root
                    || panel.draft_workspace() != workspace
                {
                    return;
                }
                panel.emit_notice(Some(notice), cx);
                if let Some(wake) = wake {
                    cx.background_executor()
                        .spawn(async move { wake() })
                        .detach();
                }
            });
        })
        .detach();
    }

    pub fn send_prompt(&mut self, cx: &mut Context<'_, Self>) {
        self.progress_sequence = self.progress_sequence.wrapping_add(1);
        if self.submission_pending {
            return;
        }
        self.sync_dialogue_memory_context(false, cx);
        // Text or rich token content queued for the next render has not reached
        // the prompt state yet; it is still what the user asked to send.
        let raw_draft = self.prompt_text(cx);
        let trimmed_draft = raw_draft.trim().to_owned();
        let submitted_quote = (!self.work_stage.is_active())
            .then(|| self.active_quote.clone())
            .flatten();
        let pending_override = self.pending_prompt_content();
        let is_work_revision = self.revision_target.is_some();
        if self.work_stage.is_active() && !is_work_revision {
            self.emit_notice(Some("notice.work_action_blocked"), cx);
            return;
        }
        let model_id = self.catalog.selected_model().map(|m| m.id.clone());
        let plan = sd::plan_prompt_submission(
            &self.agent,
            &self.composer,
            &self.knowledge_catalog,
            (model_id, self.cloud_ready, self.catalog_loading),
            (
                pending_override.as_ref(),
                submitted_quote.as_ref(),
                self.revision_target.clone(),
            ),
            cx,
        );
        match plan {
            PromptSubmissionPlan::GoalProgress => self.query_goal_progress(cx),
            PromptSubmissionPlan::Reject(notice) => {
                let effective = if is_work_revision
                    && notice == "notice.prompt_empty"
                    && let Some(att_notice) =
                        self.revision_attachment_block_notice(cx)
                {
                    att_notice
                } else {
                    notice
                };
                self.emit_notice(Some(effective), cx);
            }
            PromptSubmissionPlan::ReviseWork { target, rev_brief } => {
                self.dispatch_work_revision(target, raw_draft, rev_brief, cx);
            }
            PromptSubmissionPlan::Defer {
                active_session,
                submission,
                allow_cold_start_draft,
            } => {
                let draft_ws = self.draft_workspace();
                match sd::commit_deferred_prompt(
                    &self.agent,
                    &self.composer,
                    (
                        active_session.as_deref(),
                        draft_ws,
                        submission,
                        allow_cold_start_draft,
                    ),
                    (pending_override.as_ref(), submitted_quote),
                    &mut self.draft_quotes,
                    cx,
                ) {
                    Ok(()) => {
                        self.dialogue_memory.update(
                            cx,
                            crate::dialogue_memory::DialogueMemoryController::clear_pending_selections,
                        );
                        self.set_prompt_text("", cx);
                        self.active_quote = None;
                        if self.agent.autonomous_drain() {
                            self.sync_receipts();
                            self.refresh_board_snapshot(cx);
                            cx.notify();
                        } else {
                            self.refresh_pending_receipts(cx);
                        }
                    }
                    Err(error) => self.emit_notice(Some(error), cx),
                }
            }
            PromptSubmissionPlan::DispatchRouter {
                active_session,
                submission,
                direct_user_raw_digest,
            } => {
                let draft_ws = self.draft_workspace();
                let submitted_selection_seq =
                    self.dialogue_memory.read(cx).selection_seq();
                let executor = cx.background_executor().clone();
                let launched = sd::launch_router_dispatch(
                    (
                        &mut self.submission,
                        &mut self.submission_generation,
                        &mut self.submission_pending,
                        &mut self.submission_stop,
                    ),
                    &self.composer,
                    &self.agent,
                    (
                        submission,
                        direct_user_raw_digest,
                        active_session.clone(),
                        draft_ws,
                        pending_override.as_ref(),
                        submitted_quote.clone(),
                    ),
                    &executor,
                    cx,
                );
                self.refresh_working(cx);
                // Re-project popover from the existing read snapshot instead of
                // running a synchronous full `board_snapshot_inputs` scan (~200ms)
                // on the send hot path; full snapshot refreshes follow on commit.
                self.refresh_popover_snapshot();
                cx.notify();
                let agent = self.agent.clone();
                cx.spawn(async move |weak, cx| {
                    let (id, generation, result) = launched
                        .await_with_stop_guard(agent, cx.background_executor())
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if generation != panel.submission_generation
                            || !panel.submission_pending
                            || panel.submission != Some(id)
                        {
                            return;
                        }
                        panel.submission_pending = false;
                        panel.submission_stop = None;
                        let active = panel.active_composer_draft_key();
                        let draft_matches = !panel.work_stage.is_active()
                            && panel.prompt_text(cx).trim() == trimmed_draft;
                        if let Ok(ref committed_id) = result
                            && (draft_matches
                                || active.as_deref()
                                    != Some(committed_id.as_str()))
                        {
                            panel.drafts.remove(committed_id);
                        }
                        let effects = sd::settle_router_submission_outcome(
                            &panel.composer,
                            result,
                            (
                                active.as_deref(),
                                active_session.as_deref(),
                                draft_matches,
                            ),
                            (
                                submitted_quote.as_ref(),
                                &mut panel.active_quote,
                                &mut panel.draft_quotes,
                            ),
                            cx,
                        );
                        panel.apply_router_commit_effects(
                            effects,
                            submitted_selection_seq,
                            cx,
                        );
                    });
                })
                .detach();
            }
        }
    }

    pub(crate) fn has_queued_attachment_inputs(&self) -> bool {
        self.pending_composer_inputs
            .iter()
            .any(|input| match input {
                PendingComposerInput::LocalFiles(paths) => !paths.is_empty(),
                PendingComposerInput::StagedAttachment(_) => true,
                PendingComposerInput::DeliverableRef { .. } => false,
            })
    }

    pub(crate) fn revision_attachment_block_notice(
        &self,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        let pending_override = self.pending_prompt_content();
        let sig = self
            .live_composer_attachment_signature(pending_override.as_ref(), cx);
        if sig.has_invalid {
            Some("composer.attachment_invalid_notice")
        } else if !sig.valid.is_empty() || self.has_queued_attachment_inputs() {
            Some("notice.work_revision_attachments_unsupported")
        } else {
            None
        }
    }

    /// Dispatches a capability-gated, idempotent Work revision while keeping
    /// the user's draft & `revision_target` intact until the host settles.
    pub(crate) fn dispatch_work_revision(
        &mut self,
        target: crate::composer::ActiveRevisionTarget,
        raw_draft: String,
        rev_brief: String,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if let Some(notice) = self
            .agent
            .session_route_status(&target.root_session_id)
            .rejection_notice()
        {
            self.emit_notice(Some(notice), cx);
            return false;
        }
        let caps = crate::work_stage::evaluate_work_capabilities(
            &self.agent,
            &target.root_session_id,
            &target.work_id,
            &self.visible_receipts,
        );
        if !caps.can_revise {
            self.emit_notice(
                Some(
                    caps.blocked_reason.unwrap_or("notice.work_action_blocked"),
                ),
                cx,
            );
            return false;
        }
        if let Some(notice) = self.revision_attachment_block_notice(cx) {
            self.emit_notice(Some(notice), cx);
            return false;
        }
        let trimmed = rev_brief.trim().to_owned();
        if trimmed.is_empty() {
            self.emit_notice(Some("notice.prompt_empty"), cx);
            return false;
        }
        let (req_id, generation) = match self
            .work_stage
            .revisions
            .prepare_submit(
                &target.root_session_id,
                &target.work_id,
                &raw_draft,
                &trimmed,
            )
        {
            crate::work_stage::RevisionSubmitGate::AlreadyInFlight { .. } => {
                return false;
            }
            crate::work_stage::RevisionSubmitGate::BlockedUnknownPendingCheck {
                reason_key,
                ..
            } => {
                self.emit_notice(Some(reason_key), cx);
                return false;
            }
            crate::work_stage::RevisionSubmitGate::Dispatch {
                req_id,
                generation,
                ..
            } => (req_id, generation),
        };
        let root_id = target.root_session_id.clone();
        let work_id = target.work_id.clone();
        let req_id_for_settle = req_id.clone();
        #[cfg(test)]
        let job = if let Some(observer) = &self.revision_dispatch_observer {
            observer(&root_id, &work_id, &trimmed, &req_id)
        } else {
            sd::spawn_work_revision_job(
                self.agent.clone(),
                target,
                trimmed,
                req_id,
                cx.background_executor(),
            )
        };
        #[cfg(not(test))]
        let job = sd::spawn_work_revision_job(
            self.agent.clone(),
            target,
            trimmed,
            req_id,
            cx.background_executor(),
        );
        let expected_epoch = self.agent.service_epoch();
        let expected_route_rev = self.agent.route_revision();
        cx.spawn(async move |weak, cx| {
            let outcome = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.agent.service_epoch() != expected_epoch
                    || panel.agent.route_revision() != expected_route_rev
                {
                    let stale_outcome =
                        outcome.and(Err("work_stage.revision_unknown"));
                    let decision = panel.work_stage.revisions.settle_dispatch(
                        &root_id,
                        &work_id,
                        generation,
                        &req_id_for_settle,
                        stale_outcome,
                    );
                    if !matches!(
                        decision,
                        crate::work_stage::RevisionSettleDecision::StaleIgnored
                    ) {
                        cx.notify();
                    }
                    return;
                }
                panel.settle_work_revision_outcome(
                    &root_id,
                    &work_id,
                    generation,
                    &req_id_for_settle,
                    outcome,
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// Applies a settled `revise_work` outcome strictly to its owning
    /// `(root_session_id, work_id)` and generation fence without stealing focus,
    /// clobbering newer drafts, or reviving stopped workers.
    pub(crate) fn settle_work_revision_outcome(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        generation: u64,
        req_id: &str,
        outcome: Result<flowy_agent::DispatchWorkResult, &'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::work_stage::RevisionSettleDecision as D;
        let decision = self.work_stage.revisions.settle_dispatch(
            root_session_id,
            work_id,
            generation,
            req_id,
            outcome,
        );
        let on_owner_root =
            self.agent.active_session_id().as_deref() == Some(root_session_id);
        let on_owner_work_stage = matches!(
            &self.work_stage.active_view,
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id: r,
                work_id: w,
                ..
            } if r == root_session_id && w == work_id
        );
        let on_owner_router_target = self.work_stage.active_view.is_router()
            && on_owner_root
            && self.revision_target.as_ref().is_some_and(|t| {
                t.root_session_id == root_session_id && t.work_id == work_id
            });
        let active_on_owner_work =
            on_owner_work_stage || on_owner_router_target;
        match decision {
            D::StaleIgnored => return,
            D::Accepted {
                submitted_draft_rev,
                ..
            } => {
                if active_on_owner_work {
                    let current_raw = self.prompt_text(cx);
                    let pending_override = self.pending_prompt_content();
                    let current_attachments = self
                        .live_composer_attachment_signature(
                            pending_override.as_ref(),
                            cx,
                        );
                    let _ = self.work_stage.revisions.note_draft_edited(
                        root_session_id,
                        work_id,
                        &current_raw,
                        &current_attachments,
                    );
                    if !self.has_queued_attachment_inputs()
                        && self.work_stage.revisions.draft_matches_request(
                            root_session_id,
                            work_id,
                            req_id,
                            submitted_draft_rev,
                            Some((&current_raw, &current_attachments)),
                        )
                    {
                        if self.revision_target.as_ref().is_some_and(|t| {
                            t.root_session_id == root_session_id
                                && t.work_id == work_id
                        }) {
                            self.revision_target = None;
                        }
                        self.work_stage
                            .revisions
                            .clear_draft(root_session_id, work_id);
                        if on_owner_work_stage {
                            let key = crate::work_stage::work_draft_key(
                                root_session_id,
                                work_id,
                            );
                            let empty = InputContent::new("");
                            self.composer.update(cx, |composer, cx| {
                                composer.clear_transient_state();
                                composer.stash_current_draft(
                                    &key,
                                    Some(&empty),
                                    None,
                                    cx,
                                );
                                composer.sync_draft_context(
                                    crate::composer::ComposerSurfaceMode::ActiveChat,
                                    Some(&key),
                                );
                            });
                        }
                        self.set_prompt_text("", cx);
                    } else if on_owner_work_stage {
                        self.stash_active_view_draft(cx);
                    }
                } else if self.work_stage.revisions.draft_matches_request(
                    root_session_id,
                    work_id,
                    req_id,
                    submitted_draft_rev,
                    None,
                ) {
                    self.work_stage
                        .revisions
                        .clear_draft(root_session_id, work_id);
                    let key = crate::work_stage::work_draft_key(
                        root_session_id,
                        work_id,
                    );
                    self.composer.update(cx, |composer, _| {
                        let _ = composer.remove_inactive_draft(&key);
                    });
                }
                self.sync_receipts();
                self.refresh_board_snapshot(cx);
                if on_owner_root {
                    self.emit_notice(None, cx);
                }
                cx.emit(StudioEvent::SessionsChanged);
            }
            D::Failed { reason_key } | D::Unknown { reason_key } => {
                // Draft, revision_target, and req_id stay strictly preserved.
                if on_owner_root {
                    self.emit_notice(Some(reason_key), cx);
                }
            }
        }
        self.refresh_working(cx);
        cx.notify();
    }

    fn apply_router_commit_effects(
        &mut self,
        effects: RouterCommitEffects,
        submitted_selection_seq: u64,
        cx: &mut Context<'_, Self>,
    ) {
        match effects {
            RouterCommitEffects::ActiveSessionCommitted {
                clear_prompt_text,
            } => {
                self.submission = None;
                if clear_prompt_text {
                    self.set_prompt_text("", cx);
                }
                self.session_opened_by_user = true;
                // First activation of a shared Home Router advances the host
                // selection. Carry only the folder still selected in the UI
                // across this active commit, never a background return.
                let folder = self.draft_workspace.take();
                if self.host_owns_shell_top_bar {
                    self.drawer.update(cx, |drawer, cx| {
                        drawer.bind_team_folder(folder, cx);
                    });
                }
                self.surface = StudioSurface::Chat;
                let stale_tokens = self.dialogue_memory.update(cx, |dm, cx| {
                    dm.discard_pending_selections_up_to(
                        submitted_selection_seq,
                        cx,
                    )
                });
                if !stale_tokens.is_empty() {
                    self.composer.update(cx, |c, cx| {
                        let _ =
                            c.retain_memory_preview_not_in(&stale_tokens, cx);
                    });
                }
                self.sync_dialogue_memory_context(true, cx);
                self.refresh_chat(cx);
                self.refresh_board_snapshot(cx);
                self.refresh_mention_threads();
                self.emit_notice(None, cx);
                cx.emit(StudioEvent::SessionsChanged);
            }
            RouterCommitEffects::BackgroundSessionCommitted => {
                self.submission = None;
                self.refresh_board_snapshot(cx);
                self.refresh_mention_threads();
                cx.emit(StudioEvent::SessionsChanged);
            }
            RouterCommitEffects::FailedInActiveSession {
                notice_key,
                clear_submission,
            } => {
                if clear_submission {
                    self.submission = None;
                }
                self.emit_notice(Some(notice_key), cx);
            }
            RouterCommitEffects::Discarded => self.submission = None,
        }
        self.refresh_working(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_commit_active_submission(
        &mut self,
        submitted_selection_seq: u64,
        clear_prompt_text: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_router_commit_effects(
            RouterCommitEffects::ActiveSessionCommitted { clear_prompt_text },
            submitted_selection_seq,
            cx,
        );
    }

    pub(super) fn retry_delivery(&self, cx: &mut Context<'_, Self>) {
        if matches!(self.status, TurnStatus::DeliveryFailed)
            && let Some(expected) = self.agent.active_session_id()
        {
            self.retry_delivery_for_session(&expected, None, cx);
        }
    }

    pub(crate) fn displayed_stop_targets(&self, sid: &str) -> Vec<StopTarget> {
        // A session can open before the first authoritative board projection.
        // In that interval an empty snapshot does not mean no workers exist.
        let fallback;
        let children = if let Some(session) = self
            .read_snapshot
            .sessions
            .iter()
            .find(|session| session.summary.id == sid)
            && self.read_snapshot.engine_ready
            && self.read_snapshot.task_versions
                == Some((
                    self.agent.context_generation(),
                    self.agent.router_task_revision(),
                )) {
            session.child_works.as_slice()
        } else {
            fallback = self.agent.child_works(sid);
            fallback.as_slice()
        };
        self.agent.stop_targets_from_snapshot(
            sid,
            children,
            &self.visible_receipts,
        )
    }

    pub(crate) fn conversation_stop_targets(&self) -> Vec<StopTarget> {
        self.agent
            .active_session_id()
            .map_or_default(|sid| self.agent.session_stop_targets(&sid))
    }

    pub(crate) fn stop_single_target(
        &mut self,
        target: &StopTarget,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        match &target.target {
            TaskTarget::Session(sid)
                if target.is_root
                    && self.agent.session_role(sid) == SessionRole::Router =>
            {
                self.stop_router_reply_target(sid, cx);
            }
            TaskTarget::Session(sid) => self.stop_session_turn(sid, cx),
            TaskTarget::Receipt(rid) => self.cancel_receipt(rid, cx),
        }
    }

    pub fn stop_all_conversation_tasks(&mut self, cx: &mut Context<'_, Self>) {
        self.close_all_popovers();
        if self.submission_pending
            && let Some(stop) = &self.submission_stop
        {
            stop.store(true, Ordering::Release);
        }
        let Some(sid) = self.agent.active_session_id() else {
            cx.notify();
            return;
        };
        let expected_epoch = self.agent.service_epoch();
        for work in self.agent.child_works(&sid) {
            self.work_stage.revisions.mark_stopped(&sid, &work.work_id);
        }
        let agent = self.agent.clone();
        let job = cx.background_executor().spawn(async move {
            (agent.stop_all_in_conversation(&sid), agent.drain_updates())
        });
        cx.spawn(async move |weak, cx| {
            let (res, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.agent.service_epoch() != expected_epoch {
                    return;
                }
                panel.process_agent_updates(updates, cx);
                if let Err(error) = res {
                    panel.emit_notice(Some(error), cx);
                } else {
                    panel.sync_receipts();
                    panel.refresh_chat(cx);
                    panel.refresh_board_snapshot(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn stop_turn(&mut self, cx: &mut Context<'_, Self>) {
        let targets = self.conversation_stop_targets();
        if targets.len() + usize::from(self.submission_pending) > 1 {
            self.toggle_popover(super::ActivePopover::StopTasks);
            cx.notify();
            return;
        }
        if self.submission_pending {
            if let Some(stop) = &self.submission_stop {
                stop.store(true, Ordering::Release);
            }
            cx.notify();
        } else if let Some(single) = targets.first() {
            self.stop_single_target(single, cx);
        } else if let Some(session_id) = self.agent.active_session_id() {
            self.stop_session_turn(&session_id, cx);
        }
    }

    pub fn fill_prompt(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        self.set_prompt_text(text, cx);
    }

    /// Puts `text` in the composer when the user has not already typed there.
    pub fn seed_prompt_if_empty(
        &mut self,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let starter = text.trim();
        if starter.is_empty() || !self.prompt_text(cx).trim().is_empty() {
            return;
        }
        self.fill_prompt(starter, cx);
    }

    /// The prompt text the user sees, including text queued for the next render.
    pub(crate) fn prompt_text(&self, cx: &Context<'_, Self>) -> String {
        cq::resolve_prompt_text(
            self.prompt_pending.as_deref(),
            self.prompt_pending_content.as_ref(),
            &self.prompt,
            cx,
        )
    }

    /// Queued programmatic prompt content (rich tokens or plain text) awaiting
    /// installation into `TextareaState` on the next render pass.
    pub(crate) fn pending_prompt_content(&self) -> Option<InputContent> {
        self.prompt_pending_content
            .clone()
            .or_else(|| self.prompt_pending.as_deref().map(InputContent::new))
    }

    /// Queue prompt text for the render pass.
    ///
    /// The editing state installs programmatic text through `set_value`, which
    /// needs a `&mut Window`; most prompt entry points (session restore,
    /// background submission callbacks) run without one, so the text is applied
    /// at the top of `render`.
    pub(super) fn set_prompt_text(
        &mut self,
        text: impl Into<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.prompt_pending_content = None;
        self.prompt_pending = Some(text.into());
        cx.notify();
    }

    /// Queue rich [`InputContent`] (preserving inline tokens) for
    /// the next render pass.
    pub(crate) fn set_prompt_content(
        &mut self,
        content: InputContent,
        cx: &mut Context<'_, Self>,
    ) {
        self.prompt_pending = None;
        self.prompt_pending_content = Some(content);
        cx.notify();
    }

    /// Install queued prompt text or rich content once a window is available.
    pub(super) fn apply_prompt_pending(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        cq::apply_programmatic_prompt(
            &self.composer,
            &mut self.prompt_pending_content,
            &mut self.prompt_pending,
            window,
            cx,
        );
    }

    pub fn fill_prompt_key(
        &mut self,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        let text = self.t(key);
        self.set_prompt_text(text, cx);
    }

    pub(crate) fn cancel_queued_followup(
        &mut self,
        submission_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(active_id) = self.agent.active_session_id() else {
            return;
        };
        match self.agent.cancel_router_followup(&active_id, submission_id) {
            Ok(_) => {
                self.refresh_chat(cx);
                cx.notify();
            }
            Err(key) => self.emit_notice(Some(key), cx),
        }
    }

    /// Reconfirms a paused queued Router follow-up's workspace (or explicit
    /// `Home`) scope using the user's current validated workspace selection
    /// and resumes draining once verified.
    pub fn reconfirm_queued_followup_scope(
        &mut self,
        submission_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> Result<bool, &'static str> {
        let Some(active_id) = self.agent.active_session_id() else {
            return Ok(false);
        };
        let target_ws = self.draft_workspace();
        match self.agent.reconfirm_router_followup_scope(
            &active_id,
            submission_id,
            target_ws,
        ) {
            Ok(updated) => {
                self.emit_notice(None, cx);
                self.refresh_chat(cx);
                cx.notify();
                Ok(updated)
            }
            Err(key) => {
                self.emit_notice(Some(key), cx);
                Err(key)
            }
        }
    }

    /// Single source of truth for whether the composer can safely accept a
    /// pulled-back queued Router follow-up without clobbering user draft state
    /// or colliding with an armed revision target / in-flight submission.
    #[must_use]
    pub(super) fn can_accept_followup_pull_back(&self, cx: &gpui::App) -> bool {
        !self.work_stage.is_active()
            && self.active_quote.is_none()
            && self.revision_target.is_none()
            && !self.submission_pending
            && cq::is_pull_back_buffer_empty(
                &self.composer,
                self.prompt_pending.as_deref(),
                self.prompt_pending_content.as_ref(),
                self.pending_composer_inputs.is_empty(),
                cx,
            )
    }

    /// Atomically removes a queued Router follow-up and restores its content
    /// into the composer ONLY when the composer is completely empty (preventing
    /// accidental draft clobbering and TOCTOU loss).
    pub(crate) fn pull_back_queued_followup(
        &mut self,
        submission_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.can_accept_followup_pull_back(cx) {
            return;
        }
        match cq::try_pull_back_followup(
            &self.agent,
            &self.composer,
            submission_id,
            cx,
        ) {
            PullBackAttempt::NoActiveSession => {}
            PullBackAttempt::Restored(r) => {
                if let Some(quote) = r.quote {
                    self.active_quote = Some(quote);
                    self.quote_session = Some(r.active_session_id);
                }
                self.pending_composer_inputs.extend(r.verified_attachments);
                self.set_prompt_content(r.content, cx);
                self.pending_composer_focus = true;
                self.refresh_chat(cx);
                if r.skipped_invalid_attachment {
                    self.emit_notice(Some("composer.attachment_invalid"), cx);
                }
                cx.notify();
            }
            PullBackAttempt::AlreadyDispatched => {
                self.refresh_chat(cx);
                cx.notify();
            }
            PullBackAttempt::Error(key) => self.emit_notice(Some(key), cx),
        }
    }

    pub(crate) fn mount_composer_skill(
        &self,
        skill: SkillInvocationRef,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.composer
            .update(cx, |c, cx| c.mount_skill(&skill, false, window, cx));
    }

    pub(crate) fn open_composer_mention_trigger(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        cq::trigger_composer_mention_with_focus_restore(
            &self.prompt,
            &self.ui.overlays,
            &self.composer,
            window,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn pick_composer_local_files(&self, cx: &Context<'_, Self>) {
        let expected_epoch = self.agent.service_epoch();
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.t("composer.add_local_files").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.agent.service_epoch() != expected_epoch {
                    return;
                }
                if let Ok(Ok(Some(paths))) = result
                    && !paths.is_empty()
                {
                    panel
                        .pending_composer_inputs
                        .push(PendingComposerInput::LocalFiles(paths));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn queue_focused_composer_input(
        &mut self,
        input: PendingComposerInput,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_composer_inputs.push(input);
        self.pending_composer_focus = true;
        cx.notify();
    }

    /// Queues a pre-verified staged attachment (e.g. a Library raster image
    /// staged under `composer_staged/`) and focuses the composer on next render.
    pub fn attach_staged_file(
        &mut self,
        attachment: AttachmentReference,
        cx: &mut Context<'_, Self>,
    ) {
        self.queue_focused_composer_input(
            PendingComposerInput::StagedAttachment(attachment),
            cx,
        );
    }

    /// Queues an inline `@deliverable` reference chip and focuses the composer
    /// on next render.
    pub fn insert_deliverable_reference(
        &mut self,
        artifact_id: String,
        display_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.queue_focused_composer_input(
            PendingComposerInput::DeliverableRef {
                artifact_id,
                display_name,
            },
            cx,
        );
    }

    /// Queues a safe local file path for smart routing into the composer and
    /// focuses the editor on next render.
    pub fn insert_local_file_and_focus(
        &mut self,
        path: PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        self.queue_focused_composer_input(
            PendingComposerInput::LocalFiles(vec![path]),
            cx,
        );
    }

    pub(super) fn clear_pending_composer_inputs(&mut self) {
        self.pending_composer_inputs.clear();
        self.pending_composer_focus = false;
    }

    /// Compiles the current composer draft into a [`PromptSubmission`]
    /// snapshot without mutating editor state.
    #[must_use]
    pub fn compiled_draft_submission(
        &self,
        cx: &gpui::App,
    ) -> PromptSubmission {
        self.composer.read(cx).compile_submission(
            None,
            self.active_quote.as_ref(),
            cx,
        )
    }

    /// Whether the composer inline `@` / `/` completion popover is currently open.
    #[must_use]
    pub fn is_composer_completion_open(&self, cx: &gpui::App) -> bool {
        self.composer.read(cx).is_completion_open()
    }

    /// Explicitly confirms continuing the conversation bound to `token` under
    /// the exact `(session_id, current_route_key, service_epoch)` snapshot
    /// displayed to the user (DM-08).
    ///
    /// Stale or mismatched clicks (after a session switch, `B -> C`, or
    /// `B -> C -> B`) are rejected without writing confirmation, refresh the
    /// inline route banner, preserve the composer draft, and never auto-send.
    pub(super) fn confirm_session_route(
        &mut self,
        token: &flowy_agent::RouteConfirmationToken,
        cx: &mut Context<'_, Self>,
    ) -> Result<String, &'static str> {
        let active_session = self.agent.active_session_id();
        if active_session.as_deref() != Some(token.session_id.as_str()) {
            let refreshed_notice = active_session.as_deref().and_then(|sid| {
                self.agent.session_route_status(sid).rejection_notice()
            });
            if refreshed_notice.is_some()
                || self.notice == Some("notice.route_confirmation_required")
                || self.notice == Some("notice.route_identity_unverified")
            {
                self.emit_notice(refreshed_notice, cx);
            }
            cx.notify();
            return Err(refreshed_notice
                .unwrap_or("notice.route_confirmation_required"));
        }
        match self.agent.confirm_session_route(token) {
            Ok(route_key) => {
                if matches!(
                    self.notice,
                    Some(
                        "notice.route_confirmation_required"
                            | "notice.route_identity_unverified"
                    )
                ) {
                    self.emit_notice(None, cx);
                }
                cx.notify();
                Ok(route_key)
            }
            Err(err) => {
                let refreshed_notice = self
                    .agent
                    .session_route_status(&token.session_id)
                    .rejection_notice();
                if refreshed_notice.is_some()
                    || matches!(
                        self.notice,
                        Some(
                            "notice.route_confirmation_required"
                                | "notice.route_identity_unverified"
                        )
                    )
                {
                    self.emit_notice(refreshed_notice, cx);
                }
                cx.notify();
                Err(err)
            }
        }
    }

    /// Inline route status banner shown above the composer when an opened
    /// conversation requires explicit destination confirmation (DM-08) or the
    /// active destination is currently unverified.
    pub(super) fn route_confirmation_banner(
        &self,
        session_id: &str,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        self.route_confirmation_banner_with_ids(
            session_id,
            "confirm-session-route",
            "route-confirm-banner",
            cx,
        )
    }

    /// Same confirmation as [`Self::route_confirmation_banner`], with its own
    /// element identity so the shell notice can show the action beside the
    /// message the user already read. A second copy must not reuse the inline
    /// ids: a shared id drops the click on one of the two buttons.
    pub(super) fn route_confirmation_notice(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if self.notice != Some("notice.route_confirmation_required") {
            return None;
        }
        let session_id = self.agent.active_session_id()?;
        if !matches!(
            self.agent.session_route_status(&session_id),
            flowy_agent::SessionRouteStatus::ConfirmationRequired { .. }
        ) {
            return None;
        }
        self.route_confirmation_banner_with_ids(
            &session_id,
            "notice-confirm-session-route",
            "notice-route-confirm-banner",
            cx,
        )
    }

    fn route_confirmation_banner_with_ids(
        &self,
        session_id: &str,
        button_prefix: &str,
        banner_prefix: &str,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        use flowy_ui::{Button, Clickable as _, ControlSize, Notice};
        use gpui::{IntoElement, ParentElement as _, Styled as _, div, px};

        let notice = match self.agent.session_route_status(session_id) {
            flowy_agent::SessionRouteStatus::ConfirmationRequired {
                confirmation,
                ..
            } => {
                // Bind element identities to the exact `(session_id,
                // current_route_key, service_epoch)` snapshot so an in-flight
                // MouseDown->repaint->MouseUp gesture can NEVER carry press
                // state onto a replacement session/route/epoch button.
                let snapshot_id = format!(
                    "{}:{}:{}",
                    confirmation.session_id,
                    confirmation.current_route_key,
                    confirmation.service_epoch,
                );
                let button_id = gpui::SharedString::from(format!(
                    "{button_prefix}:{snapshot_id}"
                ));
                let banner_id = gpui::SharedString::from(format!(
                    "{banner_prefix}:{snapshot_id}"
                ));
                let weak = cx.entity().downgrade();
                let action =
                    Button::new(button_id, self.t("chat.route_confirm_action"))
                        .primary()
                        .size(ControlSize::Small)
                        .on_click(move |_event, _window, cx| {
                            let _ = weak.update(cx, |panel, cx| {
                                let _ = panel
                                    .confirm_session_route(&confirmation, cx);
                            });
                        });
                Notice::new(
                    banner_id,
                    self.t("notice.route_confirmation_required"),
                )
                .bordered()
                .trailing(action)
            }
            flowy_agent::SessionRouteStatus::DestinationUnverified => {
                Notice::new(
                    gpui::SharedString::from(format!(
                        "{banner_prefix}:unverified"
                    )),
                    self.t("notice.route_identity_unverified"),
                )
                .error()
                .bordered()
            }
            _ => return None,
        };
        let theme = self.theme;
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(theme.space(32.))
                .pb(theme.space(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(crate::STAGE_MAX_W))
                        .child(notice),
                )
                .into_any_element(),
        )
    }

    pub(super) fn apply_pending_composer_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let wants_focus = std::mem::take(&mut self.pending_composer_focus);
        let inputs = std::mem::take(&mut self.pending_composer_inputs);
        cq::apply_pending_inputs(
            &self.composer,
            inputs,
            wants_focus,
            window,
            cx,
        );
    }

    /// Initiates the PR-6 explicit isolated one-shot memory Q&A confirmation flow
    /// for the active idle root Router session using the composer's raw plain text
    /// and currently selected local preview entries. Never falls back to normal send.
    pub(crate) fn request_isolated_memory_qa(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.sync_dialogue_memory_popovers(cx);
        if self.surface != super::StudioSurface::Chat
            || self.work_stage.is_active()
        {
            self.emit_notice(Some("memory.qa_requires_session"), cx);
            return;
        }
        let Some(sid) = self.agent.active_session_id() else {
            self.emit_notice(Some("memory.qa_requires_session"), cx);
            return;
        };
        if self.agent.session_role(&sid) != SessionRole::Router
            || self.submission_pending
            || self.status.is_busy()
            || !self.conversation_stop_targets().is_empty()
            || self.revision_target.is_some()
            || !self.cached_queued_followups.is_empty()
            || !self.agent.session_pending_cards(&sid).is_empty()
        {
            self.emit_notice(Some("memory.qa_session_not_idle"), cx);
            return;
        }
        if let Some(notice) =
            self.agent.session_route_status(&sid).rejection_notice()
        {
            self.emit_notice(Some(notice), cx);
            return;
        }
        if !self.can_submit_prompt() || !self.agent.current_config().uses_live()
        {
            self.emit_notice(Some("notice.route_identity_unverified"), cx);
            return;
        }
        if self.dialogue_memory.read(cx).pending_selection_count() > 0 {
            self.emit_notice(Some("memory.qa_pending_selection"), cx);
            return;
        }
        let pending_override = self.pending_prompt_content();
        let composer = self.composer.read(cx);
        if composer.is_editor_empty(cx) && pending_override.is_none() {
            self.emit_notice(Some("notice.prompt_empty"), cx);
            return;
        }
        let Some(question) = composer.read_raw_plain_text(
            pending_override.as_ref(),
            self.active_quote.as_ref(),
            cx,
        ) else {
            self.emit_notice(Some("memory.qa_plain_text_only"), cx);
            return;
        };
        let entries = composer.memory_preview_entries().to_vec();
        if entries.is_empty() {
            self.emit_notice(Some("memory.qa_invalid_selection"), cx);
            return;
        }
        self.dialogue_memory.update(cx, |dm, cx| {
            dm.open_isolated_qa_confirm(sid, question, entries, cx);
        });
        cx.notify();
    }

    /// Clears any ephemeral PR-6 isolated Q&A confirmation modal, loading task,
    /// or temporary answer banner when leaving Studio (NAV-05).
    pub fn clear_isolated_memory_qa(&mut self, cx: &mut Context<'_, Self>) {
        let cleared = self.dialogue_memory.update(
            cx,
            crate::dialogue_memory::DialogueMemoryController::clear_isolated_qa_public,
        );
        if cleared {
            cx.notify();
        }
    }
}
