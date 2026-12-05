//! `StudioPanel` construction, child view wiring, and initial snapshot hydration.

use super::{
    ActivePopover, StudioConfig, StudioEvent, StudioPanel, StudioSurface,
    prompt_accessibility,
};
use crate::composer::{ComposerEvent, ComposerView};
use crate::drawer::PreviewState;
use crate::feed::{
    ArtifactAction, ChatFeed, OpenAttention, OpenDeliverables, OpenTask,
    QuoteMessage, RevealFile, WorkingIndicator, WorkingIndicatorEvent,
};
use flowy_agent::{AgentHandle, ProviderCatalog, SessionOrigin};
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
        let drawer_search =
            cx.new(|cx| gpui_kit::base::input::InputState::new(window, cx));
        let drawer_search_sub = cx.subscribe(
            &drawer_search,
            |panel, _, event: &gpui_kit::base::input::InputEvent, cx| {
                if matches!(event, gpui_kit::base::input::InputEvent::Change) {
                    panel.drawer_search_pending_clear = false;
                    cx.notify();
                }
            },
        );
        let prompt_sub = cx.subscribe(
            &prompt,
            |panel, _, event: &gpui_kit::base::input::InputEvent, cx| {
                match event {
                    gpui_kit::base::input::InputEvent::Focus => {
                        if panel.surface == StudioSurface::Home {
                            panel.bump_home_sparkle(cx);
                        }
                    }
                    gpui_kit::base::input::InputEvent::Change => {
                        panel.starter_confirm = None;
                        if panel.surface == StudioSurface::Home {
                            panel.home_recovery_available = false;
                        }
                        if !panel.submission_pending {
                            panel.submission = None;
                        }
                        if panel.surface != StudioSurface::Chat {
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
        let agent = if background {
            let handle =
                AgentHandle::with_config_background(store_root.clone(), llm);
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
                        cx.notify();
                    }
                    ComposerEvent::AddMenu => {
                        panel.toggle_popover(ActivePopover::AddMenu);
                        cx.notify();
                    }
                    ComposerEvent::WorkspaceMenu => {
                        panel.toggle_popover(ActivePopover::WorkspacePicker);
                        cx.notify();
                    }
                    ComposerEvent::ClearWorkspace => {
                        panel.close_all_popovers();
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
                        panel.new_task(cx);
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
                }
            });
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
        let visible_receipts = agent.visible_acceptances();
        let dismissed_receipt_ids = agent.dismissed_receipt_ids();
        let mut panel = Self {
            ui,
            theme,
            feed,
            composer,
            thumbnails,
            pending_receipts,
            visible_receipts,
            dismissed_receipt_ids,
            retrying_receipts: std::collections::HashSet::new(),
            overriding_reports: std::collections::HashSet::new(),
            pending_card_selected: std::collections::HashMap::new(),
            resolving_cards: std::collections::HashSet::new(),
            pending_card_focus: None,
            pending_cards_scroll: gpui::ScrollHandle::new(),
            pending_card_focus_handles: std::collections::HashMap::new(),
            pending_card_scroll_target: None,
            pending_card_focus_target: None,
            active_attentions: Vec::new(),
            all_attentions_map: agent.session_attention_map(),
            dismissing_attentions: std::collections::HashSet::new(),
            stale_attention_notice: None,
            expanded_reason_keys: std::collections::HashSet::new(),
            _composer_sub: composer_sub,
            _feed_sub: feed_sub,
            _open_attention_sub: open_attention_sub,
            _reveal_sub: reveal_sub,
            _deliverables_sub: deliverables_sub,
            _artifact_sub: artifact_sub,
            _inspect_sub: inspect_sub,
            _bubble_chip_sub: bubble_chip_sub,
            _preview_local_sub: preview_local_sub,
            _feed_notice_sub: feed_notice_sub,
            _retry_auto_sub: retry_auto_sub,
            _working_sub: working_sub,
            submission: None,
            submission_pending: false,
            submission_generation: 0,
            submission_stop: None,
            retrying_delivery: None,
            working,
            status,
            last_elapsed: None,
            initialized: false,
            last_drain_check: None,
            _theme_sub: theme_sub,
            _overlay_sub: overlay_sub,
            prompt,
            recent_workspaces,
            draft_workspace: None,
            recent_workspace_store_failed,
            active_workspace_status: None,
            recent_workspace_unavailable: std::collections::HashSet::new(),
            agent,
            credits: crate::CreditsViewState::Unavailable,
            board_credits: crate::BoardCreditsSnapshot::default(),
            popover: if model_info_open {
                ActivePopover::ModelInfo
            } else {
                ActivePopover::None
            },
            add_menu_page: super::AddMenuPage::Root,
            credits_close: None,
            board_snapshot: crate::ports::WorkBoardSnapshot::default(),
            popover_works: crate::router_works::PopoverWorksSnapshot::default(),
            local_env: crate::ports::LocalEnvSnapshot::default(),
            workspace_width_px: 0.0,
            workspace_height_px: 0.0,
            cached_mention_deliverables: Vec::new(),
            cached_mention_threads: Vec::new(),
            knowledge_catalog: std::sync::Arc::from([]),
            cached_sent_prompts: std::sync::Arc::from([]),
            cached_sent_prompts_key: None,
            cached_queued_followups: std::sync::Arc::from([]),
            board_state: crate::board::BoardState::default(),
            trace_filter: crate::board::TraceFilter::All,
            cached_trace: None,
            cached_diagnostics: None,
            cached_active_context_reports: None,
            last_context_telemetry_revision: 0,
            diagnostics_sub_view: crate::ports::DiagnosticsSubView::Calls,
            diagnostics_session_id: None,
            diagnostics_context_agent: crate::board::state::ROUTER_AGENT_ID
                .to_owned(),
            diagnostics_expanded_turns: std::collections::HashSet::new(),
            diagnostics_closing_turn: None,
            diagnostics_closing_turn_task: None,
            diagnostics_expanded_spans: std::collections::HashSet::new(),
            diagnostics_closing_span: None,
            diagnostics_closing_span_task: None,
            diagnostics_expanded_ctx_cats: std::collections::HashSet::new(),
            diagnostics_focused_span_id: None,
            diagnostics_copied_key: None,
            diagnostics_copy_epoch: 0,
            diagnostics_copy_task: None,
            diagnostics_sync_stamp: None,
            drawer_deck: crate::drawer::DrawerTabDeck::new(),
            drawer_tab_scroll: gpui::ScrollHandle::new(),
            drawer_open: false,
            drawer_expanded: false,
            drawer_tab_epoch: 0,
            drawer_tab_dir: 1.0,
            drawer_width_spring_epoch: 0,
            drawer_files_expanded: false,
            drawer_works_expanded: false,
            drawer_search,
            _drawer_search_sub: drawer_search_sub,
            drawer_search_pending_clear: false,
            installed_skills: Vec::new(),
            home_sparkle_epoch: 0,
            home_greeting_epoch: 0,
            home_sparkle_clicks: 0,
            starter_confirm: None,
            home_recovery_available,
            pending_composer_inputs: Vec::new(),
            pending_composer_focus: false,
            board_generation: 0,
            last_board_refresh: None,
            last_popover_works_refresh: None,
            last_chat_attention_refresh: None,
            last_trace_refresh: None,
            tiers: Vec::new(),
            i18n,
            model,
            catalog: ProviderCatalog::new(),
            cloud_ready: false,
            catalog_loading: false,
            plan,
            model_info_version,
            store_root,
            product,
            surface,
            automation_page: None,
            automation_editor: None,
            automation_confirm: None,
            conversation_automations: Vec::new(),
            notice: initial_notice,
            session_opened_by_user: false,
            deliverables: None,
            inspected_work: None,
            inspected_work_cache: std::collections::HashMap::new(),
            preview_state: PreviewState::default(),
            deliverables_view_scope:
                crate::drawer::DeliverablesFilterMode::Latest,
            drawer_width,
            drawer_resize: None,
            deliverable_statuses: std::collections::HashMap::new(),
            drawer_meta_generation: 0,
            drawer_meta_task: None,
            step_turn_toggled: std::collections::HashMap::new(),
            closing_step_turn: None,
            closing_step_turn_task: None,
            expanded_step_items: std::collections::HashSet::new(),
            closing_step_item: None,
            closing_step_item_task: None,
            drawer_step_copied: None,
            drawer_step_copy_epoch: 0,
            drawer_step_copy_task: None,
            shell_nav: flowy_ui::ShellNavState {
                dock_visible: true,
                can_back: false,
                can_forward: false,
                hosted_in_caption_bar: false,
            },
            host_owns_global_popovers: false,
            drafts: std::collections::HashMap::new(),
            active_quote: None,
            revision_target: None,
            quote_session: None,
            draft_quotes: std::collections::HashMap::new(),
            _quote_sub: quote_sub,
            prompt_pending: None,
            prompt_pending_content: None,
            _prompt_sub: prompt_sub,
            pump: None,
        };
        panel.start_pump(cx);
        panel.refresh_chat(cx);
        panel.refresh_mention_threads();
        panel.refresh_board_snapshot();
        panel.refresh_local_env();
        // A persisted failed status must be visible on the first frame too.
        panel.refresh_working(cx);
        panel
    }
}
