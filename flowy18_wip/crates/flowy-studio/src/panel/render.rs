//! `StudioPanel` host configuration sync, emitters, context-chip actions, and `Render`.

use super::{
    ActivePopover, StudioEvent, StudioPanel, StudioSurface, TierView,
    prompt_accessibility,
};
use crate::composer_state::{ComposerStateInputs, build_composer_view_state};
use crate::conversation_automations_popover::{
    ConversationAutomationsActionHandler, ConversationAutomationsPopover,
    ConversationAutomationsToggleHandler, ConversationAutomationsTrigger,
};
use flowy_agent::{Model, Plan};
use flowy_i18n::I18n;
use gpui::{AnyElement, Context, IntoElement, Render, Window};
use std::sync::Arc;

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
        self.board
            .update(cx, |board, cx| board.sync_i18n(i18n.clone(), cx));
        self.feed.update(cx, |feed, cx| feed.sync_i18n(i18n, cx));
        self.refresh_working(cx);
        let active_sid = self.agent.active_session_id();
        self.refresh_queued_followups_cache(active_sid.as_deref());
        self.refresh_mention_threads();
        self.refresh_board_snapshot(cx);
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

    pub(crate) fn starter_section(&self, cx: &Context<'_, Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let on_select: crate::starter::StarterSelectHandler =
            Arc::new(move |index, prompt, skill_hint, _window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    panel.request_fill_starter(index, prompt, skill_hint, cx);
                });
            });
        crate::starter::StarterSectionView {
            confirming_index: self.starter_confirm,
            i18n: self.i18n.clone(),
            on_select,
        }
        .into_any_element()
    }

    pub(crate) fn home_stage(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let weak_sparkle = cx.entity().downgrade();
        let on_cycle_sparkle: crate::home::HomeActionCallback =
            Arc::new(move |_window, cx| {
                let _ = weak_sparkle.update(cx, |panel, cx| {
                    panel.cycle_home_sparkle(cx);
                });
            });
        let weak_bg = cx.entity().downgrade();
        let on_toggle_bg_tasks: crate::home::HomeActionCallback =
            Arc::new(move |_window, cx| {
                let _ = weak_bg.update(cx, |panel, cx| {
                    panel.toggle_bg_tasks(cx);
                });
            });
        crate::home::HomeStageView {
            hero: self.home_hero.clone(),
            composer: self.composer.clone(),
            starter_section: self.starter_section(cx),
            desk_resume_pill: self.router_bg_pill_summary(),
            bg_tasks_open: self.popover == ActivePopover::BgTasks,
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_cycle_sparkle,
            on_toggle_bg_tasks,
        }
    }

    pub(crate) fn chat_canvas(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let on_toggle_bg_tasks: crate::chat::ToggleBgTasksHandler =
            Arc::new(move |_window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    panel.toggle_bg_tasks(cx);
                });
            });
        crate::chat::ChatCanvasView {
            feed: self.feed.clone(),
            composer: self.composer.clone(),
            working: self.working.clone(),
            pending_cards_slot: self.pending_cards_slot(cx),
            stop_handoff_slot: self.stop_handoff_slot(),
            bg_pill: self.router_bg_pill_summary(),
            bg_tasks_open: self.popover == ActivePopover::BgTasks,
            ui: self.ui.clone(),
            on_toggle_bg_tasks,
        }
    }

    pub(crate) fn workspace_picker_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let on_action: crate::workspace_picker::WorkspacePickerActionHandler =
            Arc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    use crate::workspace_picker::WorkspacePickerAction;
                    match action {
                        WorkspacePickerAction::PickFolder => {
                            panel.close_all_popovers();
                            cx.emit(StudioEvent::PickDraftWorkspace);
                            cx.notify();
                        }
                        WorkspacePickerAction::SelectDefault => {
                            panel.close_all_popovers();
                            panel.bind_default_workspace(cx);
                        }
                        WorkspacePickerAction::SelectRecent(root) => {
                            panel.close_all_popovers();
                            let _ = panel.bind_draft_workspace(&root, cx);
                        }
                        WorkspacePickerAction::TogglePinRecent(root) => {
                            panel.toggle_recent_workspace_pinned(&root, cx);
                        }
                        WorkspacePickerAction::RemoveRecent(root) => {
                            panel.remove_recent_workspace(&root, cx);
                        }
                    }
                });
            });
        crate::workspace_picker::WorkspacePickerPopover {
            recent_workspaces: self.recent_workspaces.clone(),
            recent_workspace_unavailable: self
                .recent_workspace_unavailable
                .clone(),
            draft_workspace: self.draft_workspace.clone(),
            max_height_px,
            i18n: self.i18n.clone(),
            on_action,
        }
    }

    fn studio_top_bar_action_handler(
        cx: &Context<'_, Self>,
    ) -> crate::studio_top_bar::StudioTopBarActionHandler {
        let weak = cx.entity().downgrade();
        Arc::new(move |action, _window, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.handle_studio_top_bar_action(action, cx);
            });
        })
    }

    pub(crate) fn automation_top_bar(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        crate::studio_top_bar::AutomationTopBarView {
            shell_nav: self.shell_nav,
            env_needs_attention: self.env_needs_attention(),
            credits_label: self.credits_label(),
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_action: Self::studio_top_bar_action_handler(cx),
        }
    }

    pub(crate) fn studio_top_bar(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let in_chat = self.surface == StudioSurface::Chat;
        let active_session_title = in_chat
            .then(|| {
                let raw_title = self.agent.session_title();
                let trimmed_title = raw_title.trim();
                (!trimmed_title.is_empty()).then(|| trimmed_title.to_owned())
            })
            .flatten();
        let bound_workspace = in_chat
            .then(|| {
                self.agent.active_bound_workspace().map(|root| {
                    let available = self.is_bound_workspace_available(&root);
                    (root, available)
                })
            })
            .flatten();
        let can_return_to_chat =
            self.surface == StudioSurface::Home && self.agent.has_messages();
        let deliverable_count = self.deliverable_count(cx);
        let automations_trigger = (self.surface == StudioSurface::Chat
            && !self.conversation_automations.is_empty())
        .then(|| self.conversation_automations_trigger(cx));
        crate::studio_top_bar::StudioTopBarView {
            surface: self.surface,
            active_session_title,
            bound_workspace,
            can_return_to_chat,
            deliverable_count,
            drawer_open: self.drawer_open,
            shell_nav: self.shell_nav,
            env_needs_attention: self.env_needs_attention(),
            credits_label: self.credits_label(),
            automations_trigger,
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_action: Self::studio_top_bar_action_handler(cx),
        }
    }

    pub(crate) fn automation_canvas(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        crate::automation::AutomationWelcomeView {
            top_bar: self.automation_top_bar(cx).into_any_element(),
            notice_banner: self
                .render_notice_banner()
                .map(IntoElement::into_any_element),
            i18n: self.i18n.clone(),
        }
    }

    fn conversation_automations_trigger(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let weak = cx.entity().downgrade();
        let on_toggle: ConversationAutomationsToggleHandler =
            Arc::new(move |_window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    panel.toggle_popover(ActivePopover::Automations);
                    cx.notify();
                });
            });
        ConversationAutomationsTrigger::new(
            self.conversation_automations.clone(),
            self.popover == ActivePopover::Automations,
            self.ui.clone(),
            self.i18n.clone(),
            on_toggle,
        )
        .into_any_element()
    }

    pub(crate) fn conversation_automations_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let on_action: ConversationAutomationsActionHandler =
            Arc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |_panel, cx| {
                    cx.emit(StudioEvent::Automation(Box::new(action)));
                });
            });
        ConversationAutomationsPopover::new(
            self.conversation_automations.clone(),
            self.i18n.clone(),
            on_action,
        )
    }
}

impl Render for StudioPanel {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.drain_evicted_images(window, cx);
        let active_sid = self.agent.active_session_id();
        let recoverable_home_draft_excerpt = (self.surface
            == StudioSurface::Home
            && self.home_recovery_available
            && self.composer.read(cx).is_editor_empty(cx))
        .then(|| self.composer.read(cx).recoverable_home_draft_excerpt())
        .flatten();
        let router_context_report = (self.surface == StudioSurface::Chat
            && self.agent.has_messages())
        .then(|| self.active_router_context_report(active_sid.as_deref()))
        .flatten();
        let composer_state = build_composer_view_state(ComposerStateInputs {
            surface: self.surface,
            agent: &self.agent,
            i18n: &self.i18n,
            model: self.model,
            model_label: self.model_label(),
            model_menu_open: self.is_model_menu_open(),
            cloud_ready: self.can_submit_prompt(),
            submission_pending: self.submission_pending,
            status: &self.status,
            draft_workspace: self.draft_workspace.as_ref(),
            workspace_menu_open: self.is_workspace_menu_open(),
            add_menu_open: self.is_add_menu_open(),
            installed_skills: &self.installed_skills,
            deliverables: &self.cached_mention_deliverables,
            threads: &self.cached_mention_threads,
            knowledge: &self.knowledge_catalog,
            sent_prompt_history: &self.cached_sent_prompts,
            active_quote: self.active_quote.as_ref(),
            revision_target: self.revision_target.as_ref(),
            queued_followups: &self.cached_queued_followups,
            recoverable_home_draft_excerpt: recoverable_home_draft_excerpt
                .as_deref(),
            router_context_report,
        });
        // Synchronize composer surface/session draft key BEFORE applying any
        // queued programmatic prompt so session/surface switches never stamp
        // into the previous session's or Home's persisted draft slot.
        self.composer.update(cx, |composer, cx| {
            composer.sync_state(composer_state, cx);
        });
        if self.surface == StudioSurface::Board {
            self.sync_board_view(cx);
        }
        self.apply_prompt_pending(window, cx);
        self.apply_drawer_search_pending(window, cx);
        self.apply_pending_composer_inputs(window, cx);
        self.apply_pending_card_scroll_and_focus(window, cx);
        self.studio_shell(window, cx)
    }
}
