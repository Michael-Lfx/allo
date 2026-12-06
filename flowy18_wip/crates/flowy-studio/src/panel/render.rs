//! `StudioPanel` host configuration sync, emitters, context-chip actions, and `Render`.

use super::{
    StudioEvent, StudioPanel, StudioSurface, TierView, prompt_accessibility,
};
use flowy_agent::{Model, Plan};
use flowy_i18n::I18n;
use gpui::{Context, IntoElement, Render, Window};

impl StudioPanel {
    pub fn skill_catalog(&self) -> Vec<flowy_agent::InstalledSkill> {
        self.agent.skill_catalog()
    }

    pub fn set_skill_catalog(
        &mut self,
        skills: Vec<flowy_agent::InstalledSkill>,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent.replace_skill_catalog(skills);
        cx.emit(StudioEvent::SkillsChanged);
        cx.notify();
    }

    /// Pushes a host-supplied read-only knowledge catalog for `@knowledge`
    /// mentions and forwards full entry bodies to `AgentHandle` for on-demand
    /// lookup strictly when explicitly `@`-referenced on submit.
    pub fn set_knowledge_catalog(
        &mut self,
        entries: std::sync::Arc<[crate::composer::KnowledgeMentionSeed]>,
        bodies: std::sync::Arc<std::collections::HashMap<String, String>>,
        cx: &mut Context<'_, Self>,
    ) {
        self.knowledge_catalog = entries;
        self.agent.set_knowledge_bodies(bodies);
        cx.notify();
    }

    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n.clone();
        self.prompt.update(cx, |state, _cx| {
            state.set_accessibility(prompt_accessibility(&self.i18n));
        });
        self.composer
            .update(cx, |composer, cx| composer.sync_i18n(i18n.clone(), cx));
        self.feed.update(cx, |feed, cx| feed.sync_i18n(i18n, cx));
        self.refresh_working(cx);
        let active_sid = self.agent.active_session_id();
        self.refresh_queued_followups_cache(active_sid.as_deref());
        self.refresh_mention_threads();
        self.refresh_board_snapshot();
        cx.notify();
    }

    pub fn sync_model(
        &mut self,
        model: Model,
        plan: Plan,
        model_info_version: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.model = model;
        self.plan = plan;
        self.model_info_version = model_info_version;
        self.refresh_active_context_reports();
        cx.notify();
    }

    pub fn set_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let notice = notice.or_else(|| {
            self.recent_workspace_store_failed
                .then_some("project.storage_error")
        });
        if self.notice != notice {
            self.notice = notice;
            cx.notify();
        }
    }

    pub fn credits_label(&self) -> String {
        self.credits.format_label(|key| self.i18n.t(key))
    }

    /// Label for the selected tier. Model ids stay inside the routing layer;
    /// the menu and chip only ever show product tier names.
    pub(crate) fn model_label(&self) -> String {
        self.t(self.model.name_key())
    }

    /// Replaces the tier rows after a catalog or entitlement refresh.
    pub fn set_tiers(
        &mut self,
        tiers: Vec<TierView>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tiers != tiers {
            self.tiers = tiers;
            cx.notify();
        }
    }

    pub(crate) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub(crate) fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.i18n.tf(key, vars)
    }

    /// Open the validated local folder holding `path` (rejecting executables,
    /// URIs, UNC shares, device namespaces, and symlinks / NTFS reparse points).
    pub(crate) fn reveal_file(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(folder) = crate::ports::resolve_safe_parent_dir(path) else {
            self.emit_notice(Some("project.view_failed"), cx);
            return;
        };
        if open::that(&folder).is_err() {
            self.emit_notice(Some("project.view_failed"), cx);
        }
    }

    pub(crate) fn emit_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let notice = notice.or_else(|| {
            self.recent_workspace_store_failed
                .then_some("project.storage_error")
        });
        self.notice = notice;
        cx.emit(StudioEvent::Notice(notice));
        cx.notify();
    }

    pub(crate) fn emit_model(&self, cx: &mut Context<'_, Self>) {
        cx.emit(StudioEvent::ModelChanged {
            model: self.model,
            plan: self.plan,
            model_info_version: self.model_info_version.clone(),
        });
    }

    pub fn note(&mut self, key: &'static str, cx: &mut Context<'_, Self>) {
        self.emit_notice(Some(key), cx);
    }

    pub(crate) fn refresh_mention_deliverables(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        self.cached_mention_deliverables = self
            .feed
            .read(cx)
            .artifact_items()
            .into_iter()
            .take(40)
            .map(|item| crate::composer::DeliverableMentionSeed {
                artifact_id: item.id,
                display_name: item.title,
                subtitle: (!item.description.trim().is_empty())
                    .then_some(item.description),
            })
            .collect();
    }

    pub(crate) fn refresh_mention_threads(&mut self) {
        self.cached_mention_threads = self
            .agent
            .list_sessions()
            .into_iter()
            .filter(|s| !s.archived)
            .take(40)
            .map(|session| {
                let title = crate::ports::redact_trace_text(&session.title);
                let title = if title.trim().is_empty() {
                    self.t("dock.chief_assistant")
                } else {
                    title
                };
                crate::composer::ThreadMentionSeed {
                    session_id: session.id,
                    title,
                    subtitle: None,
                }
            })
            .collect();
    }

    pub(super) fn handle_context_chip_action(
        &mut self,
        action: &crate::context_chips::ContextChipAction,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            crate::context_chips::ContextChipAction::RevealWorkspaceFile(
                path,
            ) => {
                self.reveal_file(&path.to_string_lossy(), cx);
            }
            crate::context_chips::ContextChipAction::PreviewArtifact(id) => {
                cx.emit(StudioEvent::PreviewArtifact(id.clone()));
            }
            crate::context_chips::ContextChipAction::OpenConversation(sid) => {
                self.open_session(sid, cx);
            }
            crate::context_chips::ContextChipAction::OpenExternalUrl(url) => {
                if let Some(safe_url) =
                    crate::context_chips::validated_external_http_url(url)
                {
                    let _ = open::that(&safe_url);
                }
            }
            crate::context_chips::ContextChipAction::InspectSkill(_)
            | crate::context_chips::ContextChipAction::InspectPastedSnippet(
                _,
            ) => {}
        }
    }

    /// Releases evicted GPU [`gpui::RenderImage`] atlas handles held by the
    /// thumbnail cache and drawer file previewer. Host shells call this on
    /// every root frame so images evicted during sign-out or section switches
    /// are freed even while `StudioPanel` is unmounted.
    pub fn drain_evicted_images(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.thumbnails.update(cx, |cache, cx| {
            cache.drain_evicted_images(window, cx);
        });
        self.preview_state.drain_evicted_images(window, cx);
    }
}

impl Render for StudioPanel {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.drain_evicted_images(window, cx);
        let model_label = self.model_label();
        let can_submit = self.can_submit_prompt();
        let active_sid = self.agent.active_session_id();
        let surface_mode = if self.surface == StudioSurface::Chat {
            crate::composer::ComposerSurfaceMode::ActiveChat
        } else {
            crate::composer::ComposerSurfaceMode::HomeDraft
        };
        let show_workspace_picker = self.surface == StudioSurface::Home;
        let bound_draft = self.draft_workspace.as_deref();
        let mention_workspace_root = if self.surface == StudioSurface::Home {
            self.draft_workspace.clone()
        } else {
            self.agent
                .active_bound_workspace()
                .or_else(|| self.draft_workspace.clone())
        };
        let workspace_label = bound_draft.map_or_else(
            || self.t("composer.workspace_default"),
            crate::workspaces::folder_basename,
        );
        let workspace_full_path = bound_draft.map(|root| {
            gpui::SharedString::from(crate::ports::display_path(root))
        });
        let workspace_bound = bound_draft.is_some();
        let stop_targets = active_sid
            .as_deref()
            .map_or_default(|sid| self.agent.session_stop_targets(sid));
        let all_stopping = !self.submission_pending
            && !stop_targets.is_empty()
            && stop_targets.iter().all(|t| t.stopping);
        let legacy_standard_session =
            active_sid.as_deref().is_some_and(|sid| {
                self.agent.session_role(sid)
                    == flowy_agent::SessionRole::Standard
            });
        let draft_recovery = (self.surface == StudioSurface::Home
            && self.home_recovery_available
            && self.composer.read(cx).is_editor_empty(cx))
        .then(|| {
            self.composer.read(cx).recoverable_home_draft_excerpt().map(
                |excerpt| {
                    let preview_excerpt = if excerpt.is_empty() {
                        self.t("composer.home_recovery_prefix")
                    } else {
                        format!(
                            "{}: {excerpt}",
                            self.t("composer.home_recovery_prefix")
                        )
                    };
                    crate::composer::DraftRecoveryBannerSpec {
                        preview_excerpt,
                        restore_label: self.t("composer.restore_home_draft"),
                        dismiss_label: self.t("composer.dismiss_home_draft"),
                    }
                },
            )
        })
        .flatten();
        let context_ring = (self.surface == StudioSurface::Chat
            && self.agent.has_messages())
        .then(|| {
            self.active_router_context_report(active_sid.as_deref())
                .map(crate::composer::ContextRingSnapshot::from_report)
        })
        .flatten();
        let composer_state = crate::composer::ComposerViewState {
            surface_mode,
            active_session_id: active_sid,
            model: self.model,
            model_menu_open: self.is_model_menu_open(),
            running: self.submission_pending
                || self.status.is_busy()
                || !stop_targets.is_empty(),
            stopping: matches!(self.status, flowy_agent::TurnStatus::Stopping)
                || all_stopping,
            legacy_standard_session,
            model_label: gpui::SharedString::from(model_label),
            cloud_ready: can_submit,
            active_model_supports_vision: self.model != Model::Flex
                || self.agent.active_llm_supports_vision(),
            context_ring,
            show_workspace_picker,
            workspace_menu_open: self.is_workspace_menu_open(),
            workspace_label: gpui::SharedString::from(workspace_label),
            workspace_full_path,
            workspace_bound,
            mention_workspace_root,
            installed_skills: self.installed_skills.clone(),
            deliverables: self.cached_mention_deliverables.clone(),
            threads: self.cached_mention_threads.clone(),
            knowledge: std::sync::Arc::clone(&self.knowledge_catalog),
            sent_prompt_history: std::sync::Arc::clone(
                &self.cached_sent_prompts,
            ),
            active_quote: self.active_quote.clone(),
            revision_target: self.revision_target.clone(),
            draft_recovery,
            queued_followups: std::sync::Arc::clone(
                &self.cached_queued_followups,
            ),
            submission_pending: self.submission_pending,
            add_menu_open: self.is_add_menu_open(),
        };
        // Synchronize composer surface/session draft key BEFORE applying any
        // queued programmatic prompt so session/surface switches never stamp
        // into the previous session's or Home's persisted draft slot.
        self.composer.update(cx, |composer, cx| {
            composer.sync_state(composer_state, cx);
        });
        self.apply_prompt_pending(window, cx);
        self.apply_drawer_search_pending(window, cx);
        self.apply_pending_composer_inputs(window, cx);
        self.apply_pending_card_scroll_and_focus(window, cx);
        self.studio_shell(window, cx)
    }
}
