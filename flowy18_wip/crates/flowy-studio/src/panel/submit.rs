use super::{StudioEvent, StudioPanel, StudioSurface};
use flowy_agent::{AgentWorkspace, SessionOrigin};
use gpui::{Context, Focusable as _, Window};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn new_submission_id() -> u128 {
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    (timestamp << 32) | u128::from(std::process::id() ^ (sequence as u32))
}

impl StudioPanel {
    pub(super) fn sync_quote_session(&mut self) {
        let current = self.agent.active_session_id();
        if current != self.quote_session {
            let previous = self.quote_session.take();
            self.stash_active_quote(previous);
            self.active_quote = current
                .as_deref()
                .and_then(|id| self.draft_quotes.remove(id));
            self.quote_session = current;
        }
    }

    pub(crate) fn invalidate_submission(&mut self, cx: &mut Context<'_, Self>) {
        self.submission_generation = self.submission_generation.wrapping_add(1);
        self.submission_pending = false;
        self.submission_stop = None;
        self.submission = None;
        let _ = self
            .composer
            .update(cx, |composer, _| composer.discard_submit_transaction());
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
    pub(crate) fn apply_draft_workspace(
        &mut self,
        root: Option<std::path::PathBuf>,
    ) {
        if let Some(root) = root {
            self.draft_workspace = Some(root.clone());
            self.agent.set_workspace_for_new_sessions(Some(
                AgentWorkspace::for_root(root),
            ));
            self.agent
                .set_origin_for_new_sessions(SessionOrigin::Project {
                    project_id: None,
                });
        } else {
            self.draft_workspace = None;
            self.agent.set_workspace_for_new_sessions(None);
            self.agent.set_origin_for_new_sessions(SessionOrigin::Home);
        }
    }

    pub(crate) fn set_active_quote(
        &mut self,
        role: crate::quote::QuoteRole,
        raw_text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let excerpt = crate::quote::make_quote_excerpt(raw_text);
        if excerpt.is_empty() {
            return;
        }
        self.active_quote =
            Some(crate::quote::ActiveQuote::plain(role, excerpt));
        self.quote_session = self.agent.active_session_id();
        cx.notify();
    }

    pub(crate) fn set_active_quote_from_message(
        &mut self,
        msg: &crate::feed::QuoteMessage,
        cx: &mut Context<'_, Self>,
    ) {
        let excerpt = crate::quote::make_quote_excerpt(&msg.text);
        if excerpt.is_empty() {
            return;
        }
        self.active_quote = Some(crate::quote::ActiveQuote {
            role: msg.role,
            excerpt,
            source_message_id: msg.source_message_id.clone(),
            attachment_summary: msg.attachment_summary.clone(),
            preview_image: msg.preview_image.clone(),
        });
        self.quote_session = self.agent.active_session_id();
        cx.notify();
    }

    pub(super) fn stash_active_quote(&mut self, session_id: Option<String>) {
        if let Some(id) = session_id {
            if let Some(quote) = self.active_quote.take() {
                self.draft_quotes.insert(id, quote);
            } else {
                self.draft_quotes.remove(&id);
            }
        } else {
            self.active_quote = None;
        }
    }

    fn draft_workspace(&self) -> Option<AgentWorkspace> {
        if let Some(root) = self.draft_workspace.as_ref() {
            return Some(AgentWorkspace::for_root(root.clone()));
        }
        self.agent.active_workspace()
    }

    /// Arms explicit composer revision targeting an owned child Worker from
    /// a background task row without relying on free-text target guessing.
    pub(crate) fn begin_work_revision(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        if self.agent.active_session_id().as_deref() != Some(root_session_id)
            || self.surface != StudioSurface::Chat
        {
            self.open_session(root_session_id, cx);
        }
        let cleaned = crate::ports::redact_trace_text(title.trim());
        let label = if cleaned.is_empty() {
            self.t("chat.bg_task_fallback")
        } else {
            cleaned
        };
        self.revision_target = Some(crate::composer::ActiveRevisionTarget {
            root_session_id: root_session_id.to_owned(),
            work_id: work_id.to_owned(),
            label,
        });
        cx.notify();
    }

    /// Hands off from a retired legacy `Standard` session into a fresh
    /// `Router` conversation, reusing the legacy session's bound workspace
    /// directory (failing closed without corrupting state when that directory
    /// is missing/unavailable) and preserving the user's typed draft text.
    pub fn continue_legacy_in_new_chat(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Result<String, &'static str> {
        if self.agent.is_initializing() {
            self.emit_notice(Some("library.loading"), cx);
            return Err("library.loading");
        }
        let legacy_id = self
            .agent
            .active_session_id()
            .ok_or("notice.agent_failed")?;
        match self.agent.session_role(&legacy_id) {
            flowy_agent::SessionRole::Router => return Ok(legacy_id),
            flowy_agent::SessionRole::Standard => {}
            flowy_agent::SessionRole::Worker => {
                return Err("notice.agent_failed");
            }
        }
        let bound_root = self.agent.session_bound_workspace(&legacy_id);
        if bound_root.is_none()
            && matches!(
                self.agent.session_origin(&legacy_id),
                Some(flowy_agent::SessionOrigin::Project { .. })
            )
        {
            self.emit_notice(Some("project.folder_unavailable"), cx);
            return Err("project.folder_unavailable");
        }
        let draft_text = self.prompt_text(cx);
        let active_ws = self.agent.active_workspace();

        let created = if let Some(root) = bound_root {
            let available = crate::workspaces::root_available(&root);
            self.workspace_availability
                .set_active_status(&root, available);
            if !available {
                self.emit_notice(Some("project.folder_unavailable"), cx);
                return Err("project.folder_unavailable");
            }
            let workspace = AgentWorkspace {
                project_id: active_ws.map_or_default(|ws| ws.project_id),
                root,
            };
            self.agent.create_router_project_session(workspace)
        } else {
            self.agent.create_router_session()
        };

        let new_router_id = match created {
            Ok(id) => id,
            Err(key) => {
                self.emit_notice(Some(key), cx);
                return Err(key);
            }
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
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::ActiveChat,
                Some(&new_router_id),
            );
        });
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

    pub fn send_prompt(&mut self, cx: &mut Context<'_, Self>) {
        if self.submission_pending {
            return;
        }
        if self.agent.is_initializing() {
            self.emit_notice(Some("library.loading"), cx);
            return;
        }
        if self.composer.read(cx).has_invalid_attachments() {
            self.emit_notice(Some("composer.attachment_invalid_notice"), cx);
            return;
        }
        let model = self.catalog.selected_model().map(|m| m.id.clone());
        // Text or rich token content queued for the next render has not reached
        // the prompt state yet; it is still what the user asked to send.
        let typed = self.prompt_text(cx);
        let trimmed_draft = typed.trim().to_owned();
        let submitted_quote = self.active_quote.clone();
        let pending_override = self.pending_prompt_content();
        let submission = self.composer.read(cx).compile_submission(
            pending_override.as_ref(),
            submitted_quote.as_ref(),
            cx,
        );
        let text = if submission.text.trim().is_empty() {
            submission.display_text.clone().unwrap_or_default()
        } else {
            submission.text.clone()
        };
        tracing::debug!(
            target: "flowy.prompt",
            stage = "StudioPanel::send_prompt",
            cloud_ready = self.cloud_ready,
            model = ?model,
            chars = text.chars().count(),
            skills = submission.skills.len(),
            refs = submission.references.len(),
            "enter"
        );
        if submission.is_empty() {
            tracing::debug!(
                target: "flowy.prompt",
                stage = "StudioPanel::send_prompt",
                reason = "empty",
                "reject"
            );
            self.emit_notice(Some("notice.prompt_empty"), cx);
            return;
        }
        let active_session = self.agent.active_session_id();
        let active_role = active_session
            .as_deref()
            .map(|sid| self.agent.session_role(sid));
        // The live `Standard` dual-send path is retired: legacy conversations
        // keep full history viewing, pending-card resolution, and in-flight
        // stop controls, while new prompts hand off explicitly via
        // `continue_legacy_in_new_chat` ("Continue in new chat").
        if active_role == Some(flowy_agent::SessionRole::Standard) {
            tracing::debug!(
                target: "flowy.prompt",
                stage = "StudioPanel::send_prompt",
                reason = "legacy_standard_retired",
                "reject"
            );
            self.emit_notice(Some("chat.legacy_session_handoff_hint"), cx);
            return;
        }
        if let Some(target) = self.revision_target.clone() {
            let rev_brief = text.trim().to_owned();
            if rev_brief.is_empty() {
                self.emit_notice(Some("notice.prompt_empty"), cx);
                return;
            }
            let req_id = format!("ui-rev-{:032x}", new_submission_id());
            self.revision_target = None;
            self.set_prompt_text("", cx);
            let agent = self.agent.clone();
            let job = cx.background_executor().spawn(async move {
                agent.revise_work(
                    &target.root_session_id,
                    &target.work_id,
                    &rev_brief,
                    &req_id,
                )
            });
            cx.spawn(async move |weak, cx| {
                let outcome = job.await;
                let _ = weak.update(cx, |panel, cx| {
                    match outcome {
                        Ok(_) => {
                            panel.sync_receipts();
                            panel.refresh_board_snapshot(cx);
                            panel.emit_notice(None, cx);
                            cx.emit(StudioEvent::SessionsChanged);
                        }
                        Err(code) => {
                            panel.emit_notice(Some(code), cx);
                        }
                    }
                    panel.refresh_working(cx);
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let waiting_for_cloud = self.catalog_loading
            || ((!self.cloud_ready || model.is_none())
                && self.agent.requires_cloud_ready());
        // Fresh drafts defer whenever awaiting cloud startup; existing Router
        // sessions defer only during cold-start catalog load (warm busy Routers
        // continue through `pending_router_followups`).
        let should_defer = waiting_for_cloud
            && (active_session.is_none() || self.catalog_loading);
        if should_defer {
            let draft_workspace = self.draft_workspace();
            if draft_workspace.as_ref().is_some_and(|workspace| {
                !crate::workspaces::root_available(&workspace.root)
            }) {
                self.emit_notice(Some("project.folder_unavailable"), cx);
                return;
            }
            let accepted = if let Some(router_id) = active_session.as_deref() {
                self.agent
                    .accept_deferred_router_submission(router_id, submission)
            } else {
                let draft_origin = match &draft_workspace {
                    Some(ws) => flowy_agent::SessionOrigin::Project {
                        project_id: (!ws.project_id.trim().is_empty())
                            .then(|| ws.project_id.clone()),
                    },
                    None => flowy_agent::SessionOrigin::Home,
                };
                self.agent.accept_deferred_draft_submission(
                    submission,
                    draft_origin,
                    draft_workspace,
                    flowy_agent::SessionRole::Router,
                )
            };
            match accepted {
                Ok(receipt) => {
                    tracing::debug!(
                        target: "flowy.prompt",
                        stage = "StudioPanel::send_prompt",
                        receipt = %receipt.id,
                        "accepted-deferred"
                    );
                    self.composer.update(cx, |composer, cx| {
                        composer.commit_deferred_submission(
                            pending_override.as_ref(),
                            submitted_quote.clone(),
                            cx,
                        );
                    });
                    self.set_prompt_text("", cx);
                    self.active_quote = None;
                    if let Some(sid) = active_session.as_deref() {
                        self.draft_quotes.remove(sid);
                    }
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
            return;
        }
        if !self.cloud_ready || model.is_none() {
            tracing::debug!(
                target: "flowy.prompt",
                stage = "StudioPanel::send_prompt",
                reason = "cloud_or_model",
                "reject"
            );
            self.emit_notice(Some("notice.agent_failed"), cx);
            return;
        }
        let id = *self.submission.get_or_insert_with(new_submission_id);
        self.submission_generation = self.submission_generation.wrapping_add(1);
        let generation = self.submission_generation;
        self.submission_pending = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.submission_stop = Some(stop.clone());
        self.composer.update(cx, |composer, cx| {
            composer.begin_submit_transaction(
                pending_override.as_ref(),
                submitted_quote.clone(),
                cx,
            );
        });
        self.refresh_working(cx);
        self.refresh_popover_works();
        cx.notify();
        let agent = self.agent.clone();
        let expected_generation = agent.context_generation();
        let expected_active = active_session;
        let expected_workspace = self.draft_workspace();
        let expected = expected_active.clone();
        let worker_stop = stop.clone();
        let worker_agent = agent.clone();
        let job = cx.background_executor().spawn(async move {
            let result = if worker_stop.load(Ordering::Acquire) {
                Err("notice.agent_busy")
            } else if expected_workspace.as_ref().is_some_and(|workspace| {
                !crate::workspaces::root_available(&workspace.root)
            }) {
                Err("project.folder_unavailable")
            } else {
                worker_agent.submit_router_submission_if_active(
                    id,
                    submission,
                    expected.as_deref(),
                    expected_generation,
                    expected_workspace,
                )
            };
            let stopped = if let Ok(session_id) = &result
                && worker_stop.load(Ordering::Acquire)
            {
                let _ = worker_agent.stop_router_reply(session_id);
                true
            } else {
                false
            };
            (result, stopped)
        });
        cx.spawn(async move |weak, cx| {
            let (result, stopped) = job.await;
            // A Stop click can arrive after the worker returns its receipt but
            // before this UI continuation runs. Keep it bound to that receipt.
            if !stopped
                && stop.load(Ordering::Acquire)
                && let Ok(session_id) = &result
            {
                let session_id = session_id.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = agent.stop_router_reply(&session_id);
                    })
                    .detach();
            }
            let _ = weak.update(cx, |panel, cx| {
                if generation != panel.submission_generation
                    || !panel.submission_pending
                    || panel.submission != Some(id)
                {
                    return;
                }
                panel.submission_pending = false;
                panel.submission_stop = None;
                let active = panel.agent.active_session_id();
                let draft_matches =
                    panel.prompt_text(cx).trim() == trimmed_draft;
                match result {
                    Ok(session_id)
                        if active.as_deref() == Some(session_id.as_str()) =>
                    {
                        panel.submission = None;
                        panel.composer.update(cx, |composer, cx| {
                            composer.sync_draft_context(
                                crate::composer::ComposerSurfaceMode::ActiveChat,
                                Some(&session_id),
                            );
                            composer.commit_submit_transaction(
                                if draft_matches {
                                    crate::composer::SubmitCommitDisposition::ClearActiveSession
                                } else {
                                    crate::composer::SubmitCommitDisposition::PreserveFollowUp
                                },
                                cx,
                            );
                        });
                        if draft_matches {
                            panel.set_prompt_text("", cx);
                        }
                        if panel.active_quote == submitted_quote {
                            panel.active_quote = None;
                        }
                        if submitted_quote.is_some()
                            && panel.draft_quotes.get(&session_id)
                                == submitted_quote.as_ref()
                        {
                            panel.draft_quotes.remove(&session_id);
                        }
                        panel.session_opened_by_user = true;
                        panel.draft_workspace = None;
                        panel.surface = StudioSurface::Chat;
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot(cx);
                        panel.refresh_mention_threads();
                        panel.emit_notice(None, cx);
                        cx.emit(StudioEvent::SessionsChanged);
                    }
                    Ok(session_id) => {
                        // User switched context mid-send: keep the new context's
                        // draft, tray, and completion state untouched while
                        // clearing the submitted origin draft on disk.
                        panel.submission = None;
                        panel.composer.update(cx, |composer, cx| {
                            composer.commit_submit_transaction(
                                crate::composer::SubmitCommitDisposition::ClearBackgroundSession {
                                    submitted_session_id: &session_id,
                                    active_session_id: active.as_deref(),
                                },
                                cx,
                            );
                        });
                        if submitted_quote.is_some()
                            && panel.draft_quotes.get(&session_id)
                                == submitted_quote.as_ref()
                        {
                            panel.draft_quotes.remove(&session_id);
                        }
                        panel.refresh_board_snapshot(cx);
                        panel.refresh_mention_threads();
                        cx.emit(StudioEvent::SessionsChanged);
                    }
                    Err(key) if active == expected_active => {
                        let _ = panel.composer.update(cx, |composer, _| {
                            composer.rollback_submit_transaction()
                        });
                        if !draft_matches {
                            panel.submission = None;
                        }
                        panel.emit_notice(Some(key), cx);
                    }
                    _ => {
                        let _ = panel.composer.update(cx, |composer, _| {
                            composer.discard_submit_transaction()
                        });
                        panel.submission = None;
                    }
                }
                panel.refresh_working(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn retry_delivery(&self, cx: &mut Context<'_, Self>) {
        if !matches!(self.status, flowy_agent::TurnStatus::DeliveryFailed) {
            return;
        }
        let Some(expected) = self.agent.active_session_id() else {
            return;
        };
        self.retry_delivery_for_session(&expected, None, cx);
    }

    pub(crate) fn conversation_stop_targets(
        &self,
    ) -> Vec<flowy_agent::StopTarget> {
        self.agent
            .active_session_id()
            .map_or_default(|sid| self.agent.session_stop_targets(&sid))
    }

    pub(crate) fn stop_single_target(
        &mut self,
        target: &flowy_agent::StopTarget,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        match &target.target {
            flowy_agent::TaskTarget::Session(sid) => {
                if target.is_root
                    && self.agent.session_role(sid)
                        == flowy_agent::SessionRole::Router
                {
                    self.stop_router_reply_target(sid, cx);
                } else {
                    self.stop_session_turn(sid, cx);
                }
            }
            flowy_agent::TaskTarget::Receipt(receipt_id) => {
                self.cancel_receipt(receipt_id, cx);
            }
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
        let agent = self.agent.clone();
        let job = cx.background_executor().spawn(async move {
            let res = agent.stop_all_in_conversation(&sid);
            let updates = agent.drain_updates();
            (res, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (res, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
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
        let total = targets.len() + usize::from(self.submission_pending);
        if total > 1 {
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

    /// The prompt text the user sees, including text queued for the next render.
    pub(crate) fn prompt_text(&self, cx: &Context<'_, Self>) -> String {
        if let Some(pending) = self.prompt_pending.as_deref() {
            return pending.to_owned();
        }
        if let Some(content) = self.prompt_pending_content.as_ref() {
            return content.text().to_string();
        }
        self.prompt.read(cx).value().to_string()
    }

    /// Queued programmatic prompt content (rich tokens or plain text) awaiting
    /// installation into `TextareaState` on the next render pass.
    pub(crate) fn pending_prompt_content(
        &self,
    ) -> Option<flowy_ui::InputContent> {
        if let Some(content) = self.prompt_pending_content.as_ref() {
            return Some(content.clone());
        }
        self.prompt_pending
            .as_deref()
            .map(flowy_ui::InputContent::new)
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

    /// Queue rich [`flowy_ui::InputContent`] (preserving inline tokens) for
    /// the next render pass.
    pub(crate) fn set_prompt_content(
        &mut self,
        content: flowy_ui::InputContent,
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
        let Some(content) = self.prompt_pending_content.take().or_else(|| {
            self.prompt_pending.take().map(flowy_ui::InputContent::new)
        }) else {
            return;
        };
        self.composer.update(cx, |composer, cx| {
            composer.apply_programmatic_content(content, window, cx);
        });
    }

    pub fn fill_prompt_key(
        &mut self,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        let text = self.t(key);
        self.fill_prompt(&text, cx);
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
            Err(key) => {
                self.emit_notice(Some(key), cx);
            }
        }
    }

    /// Single source of truth for whether the composer can safely accept a
    /// pulled-back queued Router follow-up without clobbering user draft state
    /// or colliding with an armed revision target / in-flight submission.
    #[must_use]
    pub(super) fn can_accept_followup_pull_back(&self, cx: &gpui::App) -> bool {
        self.composer.read(cx).is_editor_empty(cx)
            && self.active_quote.is_none()
            && self.revision_target.is_none()
            && !self.submission_pending
            && self
                .prompt_pending
                .as_deref()
                .is_none_or(|text| text.trim().is_empty())
            && self.prompt_pending_content.as_ref().is_none_or(|content| {
                content.text().trim().is_empty() && content.tokens().is_empty()
            })
            && self.pending_composer_inputs.is_empty()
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
        let Some(active_id) = self.agent.active_session_id() else {
            return;
        };
        match self.agent.cancel_router_followup(&active_id, submission_id) {
            Ok(Some(removed)) => {
                let restored_quote = removed
                    .submission
                    .as_ref()
                    .and_then(|sub| sub.quote.as_ref())
                    .map(crate::quote::ActiveQuote::from_prompt_quote);
                let content = self.composer.update(cx, |composer, _| {
                    composer.prepare_submission_prefill_content(
                        &removed.text,
                        removed.submission.as_ref(),
                        restored_quote.clone(),
                    )
                });
                if let Some(quote) = restored_quote {
                    self.active_quote = Some(quote);
                    self.quote_session = Some(active_id);
                }
                let mut skipped_invalid_attachment = false;
                if let Some(sub) = removed.submission.as_ref() {
                    for att in &sub.attachments {
                        let safe = crate::ports::resolve_safe_local_file(
                            &att.path.to_string_lossy(),
                        )
                        .and_then(|p| {
                            let meta =
                                flowy_core::fs::symlink_metadata(&p).ok()?;
                            (meta.is_file()
                                && !meta.file_type().is_symlink()
                                && !crate::ports::is_link_or_unsafe_reparse(
                                    &p, &meta,
                                ))
                            .then_some((p, meta.len()))
                        });
                        if let Some((safe_path, byte_len)) = safe {
                            let mut verified = att.clone();
                            verified.path = safe_path;
                            verified.byte_len = byte_len;
                            self.pending_composer_inputs.push(
                                super::PendingComposerInput::StagedAttachment(
                                    verified,
                                ),
                            );
                        } else {
                            skipped_invalid_attachment = true;
                        }
                    }
                }
                self.set_prompt_content(content, cx);
                self.pending_composer_focus = true;
                self.refresh_chat(cx);
                if skipped_invalid_attachment {
                    self.emit_notice(Some("composer.attachment_invalid"), cx);
                }
                cx.notify();
            }
            Ok(None) => {
                self.refresh_chat(cx);
                cx.notify();
            }
            Err(key) => {
                self.emit_notice(Some(key), cx);
            }
        }
    }

    pub(crate) fn mount_composer_skill(
        &self,
        skill: flowy_agent::SkillInvocationRef,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.composer.update(cx, |composer, cx| {
            composer.mount_skill(&skill, false, window, cx);
        });
    }

    pub(crate) fn open_composer_mention_trigger(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let prompt_fh = self.prompt.read(cx).focus_handle(cx);
        self.ui.overlays.update(cx, |host, _| {
            host.set_popup_restore_focus(&prompt_fh);
        });
        self.close_all_popovers();
        self.composer.update(cx, |composer, cx| {
            composer.trigger_at_mention(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn pick_composer_local_files(&self, cx: &Context<'_, Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.t("composer.add_local_files").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let _ = weak.update(cx, |panel, cx| {
                let Ok(Ok(Some(paths))) = result else {
                    return;
                };
                if paths.is_empty() {
                    return;
                }
                panel
                    .pending_composer_inputs
                    .push(super::PendingComposerInput::LocalFiles(paths));
                cx.notify();
            });
        })
        .detach();
    }

    /// Queues a pre-verified staged attachment (e.g. a Library raster image
    /// staged under `composer_staged/`) and focuses the composer on next render.
    pub fn attach_staged_file(
        &mut self,
        attachment: flowy_agent::AttachmentReference,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_composer_inputs
            .push(super::PendingComposerInput::StagedAttachment(attachment));
        self.pending_composer_focus = true;
        cx.notify();
    }

    /// Queues an inline `@deliverable` reference chip and focuses the composer
    /// on next render.
    pub fn insert_deliverable_reference(
        &mut self,
        artifact_id: String,
        display_name: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_composer_inputs.push(
            super::PendingComposerInput::DeliverableRef {
                artifact_id,
                display_name,
            },
        );
        self.pending_composer_focus = true;
        cx.notify();
    }

    /// Queues a safe local file path for smart routing into the composer and
    /// focuses the editor on next render.
    pub fn insert_local_file_and_focus(
        &mut self,
        path: PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_composer_inputs
            .push(super::PendingComposerInput::LocalFiles(vec![path]));
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub(super) fn clear_pending_composer_inputs(&mut self) {
        self.pending_composer_inputs.clear();
        self.pending_composer_focus = false;
    }

    /// Compiles the current composer draft into a [`flowy_agent::PromptSubmission`]
    /// snapshot without mutating editor state.
    #[must_use]
    pub fn compiled_draft_submission(
        &self,
        cx: &gpui::App,
    ) -> flowy_agent::PromptSubmission {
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

    pub(super) fn apply_pending_composer_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let wants_focus = std::mem::take(&mut self.pending_composer_focus);
        let inputs = std::mem::take(&mut self.pending_composer_inputs);
        if inputs.is_empty() && !wants_focus {
            return;
        }
        self.composer.update(cx, |composer, cx| {
            let mut focused = false;
            for input in inputs {
                match input {
                    super::PendingComposerInput::LocalFiles(paths) => {
                        composer.insert_local_files(paths, window, cx);
                    }
                    super::PendingComposerInput::StagedAttachment(
                        attachment,
                    ) => {
                        composer
                            .insert_staged_attachment(attachment, window, cx);
                        focused = true;
                    }
                    super::PendingComposerInput::DeliverableRef {
                        artifact_id,
                        display_name,
                    } => {
                        composer.insert_deliverable_token(
                            &artifact_id,
                            &display_name,
                            window,
                            cx,
                        );
                        focused = true;
                    }
                }
            }
            if wants_focus && !focused {
                composer.focus_prompt(window, cx);
            }
        });
    }
}
