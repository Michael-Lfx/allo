//! `StudioPanel` construction, child view wiring, and initial snapshot hydration.

use super::{
    ActivePopover, StudioConfig, StudioEvent, StudioPanel, StudioSurface,
    TierView,
};
use crate::composer::{ComposerEvent, ComposerView};
use crate::drawer::{DrawerEvent, WorkbenchDrawer};
use crate::feed::{
    ArtifactAction, ChatFeed, OpenAttention, OpenDeliverables, OpenTask,
    QuoteMessage, RevealFile, SaveMessageAsMemory, VerifySummaryRefreshSlot,
    WorkingIndicator, WorkingIndicatorEvent,
};
use flowy_agent::{AgentHandle, Model, Plan, ProviderCatalog, SessionOrigin};
use flowy_i18n::I18n;
use flowy_ui::UiContext;
use gpui::{AppContext, Context, Window};

impl StudioPanel {
    pub fn new(
        config: StudioConfig,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new_with_mode(config, ui, false, window, cx)
    }

    pub fn new_background(
        config: StudioConfig,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new_with_mode(config, ui, true, window, cx)
    }

    fn new_with_mode(
        config: StudioConfig,
        ui: UiContext,
        background: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            store_root = %config.store_root.display(),
            ?config.model,
            ?config.plan,
            "enter"
        );
        let StudioConfig {
            product,
            i18n,
            model,
            plan,
            model_info_version,
            model_info_open,
            store_root,
            llm,
            drawer_width,
        } = config;
        // The placeholder has to be set through the generic setter: the
        // builder form only exists on the single-line state. Without it the
        // composer renders empty and screen readers get no name.
        let prompt_placeholder = i18n.t("chat.do_anything");
        let prompt_a11y = prompt_accessibility(&i18n);
        let prompt = cx.new(|cx| {
            let mut state =
                gpui_kit::base::input::TextareaState::new(window, cx);
            state.set_placeholder(prompt_placeholder, window, cx);
            state.set_accessibility(prompt_a11y);
            state
        });
        let prompt_sub = cx.subscribe(
            &prompt,
            |panel, _, event: &gpui_kit::base::input::InputEvent, cx| {
                match event {
                    gpui_kit::base::input::InputEvent::Focus => {
                        panel.agent.prewarm_connection();
                        if panel.surface == StudioSurface::Home {
                            panel.bump_home_sparkle(cx);
                        }
                    }
                    gpui_kit::base::input::InputEvent::Change => {
                        panel.agent.prewarm_connection();
                        panel.starter_confirm = None;
                        if panel.surface == StudioSurface::Home {
                            panel.home_recovery_available = false;
                        }
                        if !panel.submission_pending {
                            panel.submission = None;
                        }
                        let revision_draft_changed =
                            panel.sync_active_revision_draft(cx);
                        if panel.surface != StudioSurface::Chat
                            || revision_draft_changed
                        {
                            cx.notify();
                        }
                    }
                    gpui_kit::base::input::InputEvent::Blur
                    | gpui_kit::base::input::InputEvent::PressEnter {
                        ..
                    } => {
                        if !panel.submission_pending {
                            panel.submission = None;
                        }
                        if panel.surface != StudioSurface::Chat {
                            cx.notify();
                        }
                    }
                }
            },
        );
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            "→ AgentHandle::with_config"
        );
        let disconnected_cloud = llm.requires_cloud_ready();
        let agent = if background {
            let handle =
                AgentHandle::with_config_background(store_root.clone(), llm);
            if disconnected_cloud {
                let _ = handle.set_service_route(None);
            }
            handle.set_autonomous_drain(true);
            handle
        } else {
            AgentHandle::with_config(store_root.clone(), llm)
        };
        if !agent.is_initializing() && agent.active_session_id().is_none() {
            agent.set_workspace_for_new_sessions(None);
            agent.set_origin_for_new_sessions(SessionOrigin::Home);
        }
        // Startup always lands on a fresh task. The previous conversation stays
        // in the sidebar and is reopened on purpose, not by launching.
        let surface = StudioSurface::Home;
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            ?surface,
            "agent ready"
        );
        let theme = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |panel, entity, cx| {
            panel.theme = entity.read(cx).resolved();
            cx.notify();
        });
        let overlay_sub = cx.subscribe(
            &ui.overlays,
            |panel, _, event: &flowy_ui::OverlayEvent, cx| {
                let flowy_ui::OverlayEvent::CloseRequested { scope, .. } =
                    event;
                panel.dismiss_overlay(scope.as_ref(), cx);
            },
        );
        let thumbnails = cx.new(|_| crate::media::ImageThumbnailCache::new());
        let feed = cx.new(|cx| {
            let mut feed = ChatFeed::new(
                ui.clone(),
                i18n.clone(),
                agent.active_session_id(),
                cx,
            );
            feed.share_thumbnail_cache(thumbnails.clone(), cx);
            feed
        });
        let working = cx.new(|cx| WorkingIndicator::new(ui.clone(), cx));
        let working_sub = cx.subscribe(
            &working,
            |panel, _, event: &WorkingIndicatorEvent, cx| match event {
                WorkingIndicatorEvent::RetryDelivery => {
                    panel.retry_delivery(cx);
                }
                WorkingIndicatorEvent::CopyError => {
                    panel.copy_active_turn_error(cx);
                }
                WorkingIndicatorEvent::InspectError => {
                    panel.handle_inspect(
                        crate::ports::InspectRequest::Diagnostics {
                            session_id: None,
                            sub_view: crate::ports::DiagnosticsSubView::Calls,
                            filter: Some(
                                crate::ports::TraceFilter::WarnAndError,
                            ),
                            focus: Some(crate::ports::InspectFocus::TurnError),
                        },
                        cx,
                    );
                }
            },
        );
        let inspect_sub = cx.subscribe(
            &feed,
            |panel, _, req: &crate::ports::InspectRequest, cx| {
                panel.handle_inspect(req.clone(), cx);
            },
        );
        let feed_sub = cx.subscribe(&feed, |panel, _, event: &OpenTask, cx| {
            panel.open_task_target(&event.0, cx);
        });
        let open_attention_sub =
            cx.subscribe(&feed, |panel, _, event: &OpenAttention, cx| {
                panel.open_attention_target(event.0.clone(), cx);
            });
        let quote_sub =
            cx.subscribe(&feed, |panel, _, event: &QuoteMessage, cx| {
                panel.set_active_quote_from_message(event, cx);
            });
        let save_memory_sub =
            cx.subscribe(&feed, |panel, _, event: &SaveMessageAsMemory, cx| {
                panel.request_save_message_as_memory(event.0.as_deref(), cx);
            });
        let reveal_sub =
            cx.subscribe(&feed, |panel, _, event: &RevealFile, cx| {
                panel.reveal_file(&event.0, cx);
            });
        let deliverables_sub =
            cx.subscribe(&feed, |panel, _, event: &OpenDeliverables, cx| {
                panel.open_deliverables(event.0.clone(), cx);
            });
        let artifact_sub =
            cx.subscribe(&feed, |panel, _, event: &ArtifactAction, cx| {
                match event {
                    ArtifactAction::Preview(id) => {
                        cx.emit(StudioEvent::PreviewArtifact(id.clone()));
                    }
                    ArtifactAction::SaveAs(id) => {
                        cx.emit(StudioEvent::SaveArtifact(id.clone()));
                    }
                    ArtifactAction::LocateSource {
                        session_id,
                        artifact_id,
                    } => cx.emit(StudioEvent::LocateArtifactSource {
                        session_id: session_id.clone(),
                        artifact_id: artifact_id.clone(),
                    }),
                    ArtifactAction::OverrideDeliver {
                        session_id,
                        report_id,
                        artifact_path,
                    } => {
                        let target = session_id
                            .clone()
                            .or_else(|| panel.agent.active_session_id());
                        if let Some(owner) = target {
                            panel.confirm_override_for_session(
                                &owner,
                                report_id,
                                artifact_path,
                                cx,
                            );
                        } else {
                            panel.emit_notice(Some("chat.publish.context"), cx);
                        }
                    }
                    ArtifactAction::UndoVerifiedMutation {
                        run_id,
                        task_id,
                        target_wal_seq,
                    } => VerifySummaryRefreshSlot::emit_undo_event(
                        &panel.agent,
                        run_id.clone(),
                        task_id.clone(),
                        *target_wal_seq,
                        cx,
                    ),
                }
            });
        let bubble_chip_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::BubbleChipActivated, cx| {
                panel.handle_context_chip_action(&event.0, cx);
            },
        );
        let preview_local_sub = cx.subscribe(
            &feed,
            |_, _, event: &crate::feed::PreviewLocalFile, cx| {
                cx.emit(StudioEvent::PreviewLocalFile(event.0.clone()));
            },
        );
        let feed_notice_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::FeedNotice, cx| {
                panel.emit_notice(Some(event.0), cx);
            },
        );
        let retry_auto_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::RetryAutomation, cx| {
                match flowy_automation::AutomationId::parse(&event.0) {
                    Ok(id) => {
                        cx.emit(StudioEvent::Automation(Box::new(
                            crate::AutomationUiAction::Retry(id),
                        )));
                    }
                    Err(_) => {
                        panel.emit_notice(Some("auto.not_found"), cx);
                    }
                }
            },
        );
        let history_page_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::HistoryPageRequest, cx| {
                super::history_paging::handle_history_page_request(
                    panel,
                    event.clone(),
                    cx,
                );
            },
        );
        let composer = cx.new(|cx| {
            let mut view = ComposerView::new(
                ui.clone(),
                prompt.clone(),
                i18n.clone(),
                model,
                Some(&store_root),
                cx,
            );
            view.share_thumbnail_cache(thumbnails.clone(), cx);
            view
        });
        let composer_obs = cx.observe(&composer, |panel, _, cx| {
            if panel.sync_active_revision_draft(cx) {
                cx.notify();
            }
        });
        let composer_sub =
            cx.subscribe(&composer, |panel, _, event: &ComposerEvent, cx| {
                match event {
                    ComposerEvent::Send => {
                        tracing::debug!(
                            target: "flowy.prompt",
                            stage = "ui.composer.Send",
                            "send"
                        );
                        panel.send_prompt(cx);
                    }
                    ComposerEvent::Stop => panel.stop_turn(cx),
                    ComposerEvent::ContinueInNewChat => {
                        let _ = panel.continue_legacy_in_new_chat(cx);
                    }
                    ComposerEvent::ModelMenu => {
                        panel.toggle_popover(ActivePopover::ModelMenu);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    ComposerEvent::AddMenu => {
                        panel.toggle_popover(ActivePopover::AddMenu);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    ComposerEvent::WorkspaceMenu => {
                        panel.toggle_popover(ActivePopover::WorkspacePicker);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    ComposerEvent::PermissionMenu => {
                        panel.toggle_popover(ActivePopover::PermissionMode);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    ComposerEvent::ClearWorkspace => {
                        panel.close_all_popovers();
                        panel.sync_dialogue_memory_popovers(cx);
                        panel.bind_default_workspace(cx);
                    }
                    ComposerEvent::SkillLimitReached => {
                        panel.emit_notice(
                            Some("composer.skill_limit_reached"),
                            cx,
                        );
                    }
                    ComposerEvent::Notice(key) => {
                        panel.emit_notice(Some(key), cx);
                    }
                    ComposerEvent::HomeDraftRestored(quote) => {
                        panel.home_recovery_available = false;
                        if let Some(q) = quote {
                            panel.active_quote = Some(q.clone());
                        }
                        cx.notify();
                    }
                    ComposerEvent::HomeDraftDismissed => {
                        panel.home_recovery_available = false;
                        cx.notify();
                    }
                    ComposerEvent::ClearQuote => {
                        panel.active_quote = None;
                        cx.notify();
                    }
                    ComposerEvent::ClearRevisionTarget => {
                        panel.revision_target = None;
                        cx.notify();
                    }
                    ComposerEvent::CloudNotReady => {
                        panel.open_popover(ActivePopover::ModelMenu);
                        panel.emit_notice(
                            Some("notice.model_setup_required"),
                            cx,
                        );
                    }
                    ComposerEvent::NewTask => {
                        if panel.host_owns_shell_top_bar {
                            if panel.is_work_stage_active() {
                                panel.open_primary_router(cx);
                            }
                            let _ = panel.fold_current_section(cx);
                        } else {
                            panel.new_task(cx);
                        }
                    }
                    ComposerEvent::TokenActivated(action) => {
                        panel.handle_context_chip_action(action, cx);
                    }
                    ComposerEvent::PreviewLocalFile(request) => {
                        cx.emit(StudioEvent::PreviewLocalFile(request.clone()));
                    }
                    ComposerEvent::OpenContextDiagnostics => {
                        let session_id = panel.agent.active_session_id();
                        panel.handle_inspect(
                            crate::ports::InspectRequest::Diagnostics {
                                session_id,
                                sub_view:
                                    crate::ports::DiagnosticsSubView::Context,
                                filter: None,
                                focus: None,
                            },
                            cx,
                        );
                    }
                    ComposerEvent::CancelQueuedFollowup(submission_id) => {
                        panel.cancel_queued_followup(submission_id, cx);
                    }
                    ComposerEvent::PullBackQueuedFollowup(submission_id) => {
                        panel.pull_back_queued_followup(submission_id, cx);
                    }
                    ComposerEvent::ReconfirmQueuedFollowup(submission_id) => {
                        let _ = panel
                            .reconfirm_queued_followup_scope(submission_id, cx);
                    }
                    ComposerEvent::MemoryPicker => {
                        panel.sync_dialogue_memory_context(false, cx);
                        panel.toggle_popover(ActivePopover::MemoryPicker);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    ComposerEvent::RemoveMemoryPreview(item_id) => {
                        panel.composer.update(cx, |c, cx| {
                            let _ = c.remove_memory_preview(item_id, cx);
                        });
                        panel.dialogue_memory.update(cx, |dm, cx| {
                            let _ = dm.cancel_pending_selection(item_id, cx);
                            dm.set_preview_notice(None, cx);
                        });
                        cx.notify();
                    }
                    ComposerEvent::DismissMemoryPreviewNotice => {
                        panel.dialogue_memory.update(cx, |dm, cx| {
                            dm.set_preview_notice(None, cx);
                        });
                        cx.notify();
                    }
                    ComposerEvent::SendWithMemory => {
                        panel.request_isolated_memory_qa(cx);
                    }
                }
            });
        let board = cx.new(|cx| {
            flowy_board::BoardView::new(ui.clone(), i18n.clone(), cx)
        });
        let board_sub = cx.subscribe(
            &board,
            |panel, _, event: &flowy_board::BoardEvent, cx| {
                panel.handle_board_event(event.clone(), cx);
            },
        );
        let work_actions =
            cx.new(|_| crate::work_action_runner::WorkActionRunner::new());
        let work_actions_sub = cx.subscribe(
            &work_actions,
            |panel,
             _,
             outcome: &crate::work_action_runner::WorkActionOutcome,
             cx| {
                panel.handle_work_action_outcome(outcome.clone(), cx);
            },
        );
        let work_actions_obs =
            cx.observe(&work_actions, |_panel, _runner, cx| {
                cx.notify();
            });
        let drawer = cx.new(|cx| {
            WorkbenchDrawer::new(
                agent.clone(),
                feed.clone(),
                ui.clone(),
                i18n.clone(),
                drawer_width,
                window,
                cx,
            )
        });
        let drawer_sub =
            cx.subscribe(&drawer, |panel, _, event: &DrawerEvent, cx| {
                panel.handle_drawer_event(event.clone(), cx);
            });
        let drawer_obs = cx.observe(&drawer, |_panel, _drawer, cx| {
            cx.notify();
        });
        let dialogue_memory = cx.new(|cx| {
            crate::dialogue_memory::DialogueMemoryController::new(
                agent.clone(),
                window,
                cx,
            )
        });
        let dialogue_memory_sub = cx.subscribe(
            &dialogue_memory,
            |panel,
             _,
             event: &crate::dialogue_memory::DialogueMemoryEvent,
             cx| {
                panel.handle_dialogue_memory_event(event.clone(), cx);
            },
        );
        let dialogue_memory_obs = cx.observe(&dialogue_memory, |_, _, cx| {
            cx.notify();
        });
        let subscriptions = vec![
            composer_sub,
            composer_obs,
            board_sub,
            work_actions_sub,
            work_actions_obs,
            drawer_sub,
            drawer_obs,
            dialogue_memory_sub,
            dialogue_memory_obs,
            feed_sub,
            open_attention_sub,
            reveal_sub,
            deliverables_sub,
            artifact_sub,
            inspect_sub,
            bubble_chip_sub,
            preview_local_sub,
            feed_notice_sub,
            retry_auto_sub,
            history_page_sub,
            working_sub,
            theme_sub,
            overlay_sub,
            quote_sub,
            save_memory_sub,
            prompt_sub,
        ];
        let home_recovery_available =
            composer.read(cx).recoverable_home_draft_excerpt().is_some();
        let status = agent.turn_status();
        let (recent_workspaces, recent_workspace_store_failed) =
            match crate::workspaces::load_or_migrate(&store_root) {
                Ok(workspaces) => (workspaces, false),
                Err(_) => (Vec::new(), true),
            };
        let initial_notice =
            recent_workspace_store_failed.then_some("project.storage_error");
        // Read the journal up front: an accepted message outlives the process,
        // so it must be visible again before anything is submitted this run.
        let pending_receipts = agent.pending_acceptances();
        let visible_receipts = std::sync::Arc::new(agent.visible_acceptances());
        let dismissed_receipt_ids = agent.dismissed_receipt_ids();
        let mut panel = Self {
            ui,
            theme,
            feed,
            composer,
            board,
            thumbnails,
            pending_receipts,
            visible_receipts,
            dismissed_receipt_ids,
            overriding_reports: std::collections::HashSet::new(),
            pending_card_selected: std::collections::HashMap::new(),
            work_actions,
            drawer,
            dialogue_memory,
            pending_card_focus: None,
            pending_cards_scroll: gpui::ScrollHandle::new(),
            pending_card_focus_handles: std::collections::HashMap::new(),
            pending_card_scroll_target: None,
            pending_card_focus_target: None,
            pending_cards_expanded: false,
            work_stage: crate::work_stage::WorkStageState::default(),
            active_attentions: Vec::new(),
            all_attentions_map: std::sync::Arc::new(
                agent.session_attention_map(),
            ),
            board_work_progress: std::sync::Arc::default(),
            stale_attention_notice: None,
            expanded_reason_keys: std::collections::HashSet::new(),
            _subscriptions: subscriptions,
            submission: None,
            submission_pending: false,
            submission_generation: 0,
            submission_stop: None,
            working,
            status,
            last_elapsed: None,
            initialized: false,
            last_drain_check: None,
            prompt,
            recent_workspaces,
            draft_workspace: None,
            recent_workspace_store_failed,
            workspace_availability:
                crate::workspace_availability::WorkspaceAvailabilityCache::default(),
            agent,
            credits: crate::CreditsViewState::Unavailable,
            board_credits: crate::BoardCreditsSnapshot::default(),
            prev_active_turn_ids: std::collections::BTreeSet::new(),
            popover: if model_info_open {
                ActivePopover::ModelInfo
            } else {
                ActivePopover::None
            },
            add_menu_page: super::AddMenuPage::Root,
            credits_close: None,
            board_snapshot: crate::ports::WorkBoardSnapshot::default(),
            read_snapshot: crate::board_projection::StudioReadSnapshot::default(),
            read_snapshot_rev: 0,
            last_synced_drawer_snapshot_rev: std::cell::Cell::new(u64::MAX),
            task_drawer_cache: crate::router_works::TaskDrawerCache::default(),
            popover_works: crate::router_works::PopoverWorksSnapshot::default(),
            local_env: crate::ports::LocalEnvSnapshot::default(),
            workspace_width_px: 0.0,
            workspace_height_px: 0.0,
            cached_mention_deliverables: Vec::new(),
            cached_mention_threads: Vec::new(),
            knowledge_catalog: std::sync::Arc::from([]),
            opus_mentions: std::sync::Arc::from([]),
            cached_sent_prompts: std::sync::Arc::from([]),
            cached_sent_prompts_key: None,
            cached_queued_followups: std::sync::Arc::from([]),
            trace_filter: crate::board::TraceFilter::All,
            diagnostics_cache:
                crate::diagnostics_cache::DiagnosticsTraceCache::default(),
            installed_skills: Vec::new(),
            home_hero: crate::home::HomeHeroState::default(),
            starter_confirm: None,
            home_recovery_available,
            pending_composer_inputs: Vec::new(),
            pending_composer_focus: false,
            board_generation: 0,
            snapshot_coordinator:
                crate::snapshot_coordinator::StudioSnapshotCoordinator::new(),
            board_snapshot_collect_inflight: false,
            board_snapshot_collect_coalesced: 0,
            board_snapshot_inflight_fingerprint: None,
            board_snapshot_active_reason:
                crate::snapshot_coordinator::SnapshotRefreshReason::Unspecified,
            board_snapshot_pending_sync_visible: false,
            last_board_refresh: None,
            last_popover_works_refresh: None,
            last_chat_attention_refresh: None,
            last_trace_refresh: None,
            verify_summary_refresh: VerifySummaryRefreshSlot::new(),
            tiers: Vec::new(),
            i18n,
            model,
            local_model_name: String::new(),
            catalog: ProviderCatalog::new(),
            cloud_ready: false,
            catalog_loading: false,
            plan,
            model_info_version,
            store_root,
            product,
            surface,
            conversation_automations: Vec::new(),
            notice: initial_notice,
            session_opened_by_user: false,
            shell_nav: flowy_ui::ShellNavState {
                dock_visible: true,
                can_back: false,
                can_forward: false,
                hosted_in_caption_bar: false,
            },
            host_owns_global_popovers: false,
            host_owns_shell_top_bar: false,
            shell_content_size_px: (0.0, 0.0),
            cached_can_fold: false,
            last_fold_sync_session: None,
            pending_fold_active: false,
            fold_state_dirty: true,
            drafts: std::collections::HashMap::new(),
            active_quote: None,
            revision_target: None,
            quote_session: None,
            draft_quotes: std::collections::HashMap::new(),
            prompt_pending: None,
            prompt_pending_content: None,
            pump: None,
            history_window: crate::feed::HistoryWindowController::default(),
            #[cfg(test)]
            history_page_observer: None,
            #[cfg(test)]
            revision_dispatch_observer: None,
        };
        panel.start_pump(cx);
        panel.refresh_chat(cx);
        panel.refresh_mention_threads();
        panel.refresh_local_env();
        // A persisted failed status must be visible on the first frame too.
        panel.refresh_working(cx);
        panel
    }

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

    /// Replaces the `@` opus list. The manuscript is not copied into the composer.
    pub fn set_opus_mentions(
        &mut self,
        entries: std::sync::Arc<[crate::composer::OpusMentionSeed]>,
        cx: &mut Context<'_, Self>,
    ) {
        self.opus_mentions = entries;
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
        self.drawer
            .update(cx, |drawer, cx| drawer.sync_i18n(i18n.clone(), cx));
        self.feed.update(cx, |feed, cx| feed.sync_i18n(i18n, cx));
        self.refresh_working(cx);
        let active_sid = self.agent.active_session_id();
        self.refresh_queued_followups_cache(active_sid.as_deref());
        self.refresh_mention_threads();
        self.refresh_board_snapshot_for_reason(
            crate::snapshot_coordinator::SnapshotRefreshReason::HostResync,
            cx,
        );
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
        self.drawer.update(cx, |drawer, cx| {
            drawer.drain_evicted_images(window, cx);
        });
    }

    pub(crate) fn open_drawer_file_preview(
        &mut self,
        path: String,
        cx: &mut Context<'_, Self>,
    ) {
        if path.trim().is_empty() {
            return;
        }
        self.drawer.update(cx, |d, _| d.drawer_open = true);
        self.set_preview_file(Some(path), cx);
    }

    pub(crate) fn set_preview_file(
        &mut self,
        path: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync_drawer_host_quiet(cx);
        let (notice, refresh_trace, needs_ctx) = self
            .drawer
            .update(cx, |d, cx| d.set_preview_file_local(path, cx));
        if needs_ctx {
            self.refresh_active_context_reports();
        }
        if refresh_trace {
            self.refresh_trace_cache(cx);
        } else if needs_ctx {
            self.sync_drawer_host_quiet(cx);
        }
        if let Some(notice) = notice {
            self.emit_notice(Some(notice), cx);
        }
    }
}

pub(super) fn prompt_accessibility(
    i18n: &I18n,
) -> gpui_kit::base::input::InputAccessibility {
    let label = gpui::SharedString::from(i18n.t("chat.do_anything"));
    gpui_kit::base::input::InputAccessibility::new(Some(
        gpui::Role::MultilineTextInput,
    ))
    .with_label(Some(label.clone()))
    .with_placeholder(Some(label))
    .with_accessibility_id(Some("chat-prompt".into()))
}
