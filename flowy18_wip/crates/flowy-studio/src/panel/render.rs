//! `StudioPanel` top-level shell rendering, popovers, home/chat views, and `Render`.

use super::{ActivePopover, StudioEvent, StudioPanel, StudioSurface};
use crate::composer_state::{ComposerStateInputs, build_composer_view_state};
use crate::conversation_automations_popover::{
    ConversationAutomationsPopover, ConversationAutomationsTrigger,
};
use crate::popover_layout::{
    StudioWorkspaceFrame, composer_popover_max_height,
    composer_trigger_popover_above, render_notice_banner,
    render_studio_workspace_frame, surface_supports_drawer,
};
use flowy_ui as theme;
use flowy_ui::Clickable as _;
use gpui::prelude::*;
use gpui::{AnyElement, Context, IntoElement, Render, Window};
use std::sync::Arc;

type PanelActionCb =
    Arc<dyn Fn(&mut Window, &mut gpui::App) + Send + Sync + 'static>;
type PanelArgCb<A> =
    Arc<dyn Fn(A, &mut Window, &mut gpui::App) + Send + Sync + 'static>;

impl StudioPanel {
    fn panel_cb(
        cx: &Context<'_, Self>,
        f: impl Fn(&mut Self, &mut Context<'_, Self>) + Send + Sync + 'static,
    ) -> PanelActionCb {
        let weak = cx.entity().downgrade();
        Arc::new(move |_window, cx| {
            let _ = weak.update(cx, |panel, cx| f(panel, cx));
        })
    }

    fn panel_arg_cb<A: 'static>(
        cx: &Context<'_, Self>,
        f: impl Fn(&mut Self, A, &mut Context<'_, Self>) + Send + Sync + 'static,
    ) -> PanelArgCb<A> {
        let weak = cx.entity().downgrade();
        Arc::new(move |arg, _window, cx| {
            let _ = weak.update(cx, |panel, cx| f(panel, arg, cx));
        })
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
        let route_banner = self
            .agent
            .active_session_id()
            .and_then(|sid| self.route_confirmation_banner(&sid, cx));
        crate::home::HomeStageView {
            hero: self.home_hero.clone(),
            composer: self.composer.clone(),
            route_banner,
            starter_section: self.starter_section(cx),
            desk_resume_pill: if self.host_owns_shell_top_bar {
                None
            } else {
                self.router_bg_pill_summary()
            },
            bg_tasks_open: self.popover == ActivePopover::BgTasks,
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_cycle_sparkle: Self::panel_cb(cx, Self::cycle_home_sparkle),
            on_toggle_bg_tasks: Self::panel_cb(cx, Self::toggle_bg_tasks),
        }
    }

    pub(crate) fn chat_canvas(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let work_member_bar = self.work_member_bar_element(cx);
        let work_stage_body = self.work_stage_body_element(cx);
        let show_composer = if work_stage_body.is_some() {
            let caps = self.active_work_capabilities();
            caps.can_revise
                && !caps.is_needs_verification
                && !caps.is_readonly_receipt
        } else {
            true
        };
        let in_work_stage = work_stage_body.is_some();
        // Pending cards stay off the work stage. The route confirmation still
        // has to sit above that composer, or send is blocked with no action.
        let pending_cards_slot = if in_work_stage {
            self.agent
                .active_session_id()
                .and_then(|sid| self.route_confirmation_banner(&sid, cx))
        } else {
            self.pending_cards_slot(cx)
        };
        let bg_tasks_open = self.popover == ActivePopover::BgTasks;
        // Keep the pending-decision capsule uncluttered by omitting the
        // redundant chat `bg-tasks-pill` unless its popover is actively open
        // and needs the `bg-tasks-trigger` anchor.
        let bg_pill = if self.host_owns_shell_top_bar
            || (!in_work_stage
                && pending_cards_slot.is_some()
                && !bg_tasks_open)
        {
            None
        } else {
            self.router_bg_pill_summary()
        };
        crate::chat::ChatCanvasView {
            feed: self.feed.clone(),
            work_member_bar,
            work_stage_body,
            show_composer,
            composer: self.composer.clone(),
            working: self.working.clone(),
            pending_cards_slot: pending_cards_slot
                .unwrap_or_else(|| gpui::div().into_any_element()),
            stop_handoff_slot: self.stop_handoff_slot(),
            isolated_qa_slot: crate::dialogue_memory::DialogueMemoryController::render_isolated_qa_banner(
                &self.dialogue_memory,
                &self.i18n,
                self.theme,
                cx,
            ),
            bg_pill,
            bg_tasks_open,
            ui: self.ui.clone(),
            on_toggle_bg_tasks: Self::panel_cb(cx, Self::toggle_bg_tasks),
        }
    }

    pub(crate) fn workspace_picker_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        use crate::workspace_picker::WorkspacePickerAction as A;
        let on_action =
            Self::panel_arg_cb(cx, |panel, action, cx| match action {
                A::PickFolder => {
                    panel.close_all_popovers();
                    cx.emit(StudioEvent::PickDraftWorkspace);
                    cx.notify();
                }
                A::SelectDefault => {
                    panel.close_all_popovers();
                    panel.bind_default_workspace(cx);
                }
                A::SelectRecent(root) => {
                    panel.close_all_popovers();
                    let _ = panel.bind_draft_workspace(&root, cx);
                }
                A::TogglePinRecent(root) => {
                    panel.toggle_recent_workspace_pinned(&root, cx);
                }
                A::RemoveRecent(root) => {
                    panel.remove_recent_workspace(&root, cx);
                }
            });
        crate::workspace_picker::WorkspacePickerPopover {
            recent_workspaces: self.recent_workspaces.clone(),
            recent_workspace_unavailable: self
                .workspace_availability
                .recent_unavailable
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
        Self::panel_arg_cb(cx, Self::handle_studio_top_bar_action)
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
        let matter_selector_trigger = (in_chat
            && !self.work_stage.is_active()
            && self.dialogue_memory.read(cx).is_available_for_ui()
            && self.agent.active_session_id().as_deref().is_some_and(|sid| {
                self.agent.session_role(sid) != flowy_agent::SessionRole::Worker
            }))
        .then(|| {
            crate::dialogue_memory::DialogueMemoryController::render_selector_trigger(
                &self.dialogue_memory,
                self.popover == ActivePopover::MatterSelector,
                &self.i18n,
                self.theme,
                &self.ui,
                cx,
                {
                    let weak = cx.entity().downgrade();
                    move |_, cx| {
                        let _ = weak.update(cx, |panel, cx| {
                            panel.sync_dialogue_memory_context(false, cx);
                            panel.toggle_popover(ActivePopover::MatterSelector);
                            panel.sync_dialogue_memory_popovers(cx);
                            cx.notify();
                        });
                    }
                },
            )
        });
        let automations_trigger =
            self.conversation_automations_trigger(cx.entity().downgrade());
        crate::studio_top_bar::StudioTopBarView {
            surface: self.surface,
            active_session_title,
            bound_workspace,
            can_return_to_chat,
            deliverable_count,
            drawer_open: self.drawer.read(cx).is_open(),
            shell_nav: self.shell_nav,
            host_owns_shell_top_bar: self.host_owns_shell_top_bar,
            env_needs_attention: self.env_needs_attention(),
            credits_label: self.credits_label(),
            matter_selector_trigger,
            automations_trigger,
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_action: Self::studio_top_bar_action_handler(cx),
        }
    }

    pub(crate) fn render_notice_banner(
        &self,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        render_notice_banner(self.notice, &self.i18n, self.theme)
    }

    pub(crate) fn cycle_home_sparkle(&mut self, cx: &mut Context<'_, Self>) {
        self.home_hero.cycle_sparkle();
        cx.notify();
    }

    pub(crate) fn bump_home_sparkle(&mut self, cx: &mut Context<'_, Self>) {
        self.home_hero.bump_sparkle();
        cx.notify();
    }

    pub(crate) fn has_non_empty_composer_draft(&self, cx: &gpui::App) -> bool {
        if let Some(pending) = self.pending_prompt_content()
            && (!pending.text().trim().is_empty()
                || !pending.tokens().is_empty())
        {
            return true;
        }
        let editor = self.prompt.read(cx);
        !editor.value().trim().is_empty() || !editor.tokens().is_empty()
    }

    pub(crate) fn request_fill_starter(
        &mut self,
        index: usize,
        prompt: String,
        skill_hint: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.has_non_empty_composer_draft(cx)
            && self.starter_confirm != Some(index)
        {
            self.starter_confirm = Some(index);
            cx.notify();
            return;
        }
        self.starter_confirm = None;
        self.home_hero.bump_sparkle();
        if let Some(hint) = skill_hint
            && let Some(skill) = crate::starter::find_matching_installed_skill(
                &self.installed_skills,
                hint,
            )
            .cloned()
        {
            let content = self.composer.update(cx, |composer, _| {
                composer.prepare_skill_prefill_content(&skill, &prompt)
            });
            self.set_prompt_content(content, cx);
            return;
        }
        self.fill_prompt(&prompt, cx);
    }

    pub(crate) fn set_credit_hover(
        &mut self,
        hovered: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if hovered {
            self.credits_close = None;
            if self.popover == ActivePopover::None
                && self.ui.overlays.read(cx).active_scope().is_none()
            {
                self.popover = ActivePopover::Credits;
                cx.notify();
            }
            return;
        }
        if self.popover != ActivePopover::Credits {
            return;
        }
        self.credits_close = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(crate::motion::FAST).await;
            let _ = weak.update(cx, |app, cx| {
                if app.popover == ActivePopover::Credits {
                    app.popover = ActivePopover::None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn handle_global_status_action(
        &mut self,
        action: crate::studio_top_bar::GlobalStatusAction,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::studio_top_bar::GlobalStatusAction;
        match action {
            GlobalStatusAction::ToggleEnvStatus => {
                let opening = self.popover != ActivePopover::EnvStatus;
                self.toggle_popover(ActivePopover::EnvStatus);
                if opening {
                    self.refresh_local_env();
                }
                cx.notify();
            }
            GlobalStatusAction::ToggleCredits => {
                self.toggle_popover(ActivePopover::Credits);
                cx.notify();
            }
            GlobalStatusAction::SetCreditHover(hovered) => {
                self.set_credit_hover(hovered, cx);
            }
            GlobalStatusAction::ToggleSemanticVerify => {
                self.toggle_semantic_verify(cx);
            }
        }
    }

    pub(super) fn handle_studio_top_bar_action(
        &mut self,
        action: crate::studio_top_bar::StudioTopBarAction,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::studio_top_bar::StudioTopBarAction;
        match action {
            StudioTopBarAction::ShellNav(cmd) => {
                cx.emit(StudioEvent::ShellNav(cmd));
            }
            StudioTopBarAction::OpenWorkspaceFolder(root) => {
                self.open_workspace_folder(&root, cx);
            }
            StudioTopBarAction::ToggleDeliverables => {
                self.toggle_deliverables(cx);
            }
            StudioTopBarAction::ReturnToChat => {
                self.set_surface(StudioSurface::Chat, cx);
            }
            StudioTopBarAction::GlobalStatus(global) => {
                self.handle_global_status_action(global, cx);
            }
        }
    }

    pub(super) const fn env_needs_attention(&self) -> bool {
        !matches!(self.local_env.overall, crate::ports::EnvSeverity::Ready)
    }

    fn global_status_action_handler(
        cx: &Context<'_, Self>,
    ) -> crate::studio_top_bar::GlobalStatusActionHandler {
        Self::panel_arg_cb(cx, Self::handle_global_status_action)
    }

    pub fn render_global_status_triggers(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        crate::studio_top_bar::GlobalStatusTriggersView {
            env_needs_attention: self.env_needs_attention(),
            credits_label: self.credits_label(),
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_action: Self::global_status_action_handler(cx),
        }
        .into_any_element()
    }

    pub fn render_global_status_popover(
        &self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let kind =
            crate::studio_top_bar::GlobalStatusPopoverKind::from_active_popover(
                self.popover,
            )?;
        let anchor_override = self
            .host_owns_shell_top_bar
            .then_some("user-avatar-trigger");
        Some(
            crate::studio_top_bar::GlobalStatusPopoverView {
                kind,
                env_anchor_override: anchor_override,
                credits_anchor_override: anchor_override,
                local_env: self.local_env.clone(),
                plan: self.plan,
                credits: self.credits.clone(),
                ui: self.ui.clone(),
                i18n: self.i18n.clone(),
                on_action: Self::global_status_action_handler(cx),
            }
            .into_any_element(),
        )
    }

    fn dismiss_model_info(&mut self, cx: &mut Context<'_, Self>) {
        self.model_info_version = env!("CARGO_PKG_VERSION").to_string();
        self.emit_model(cx);
        self.close_all_popovers();
        cx.notify();
    }

    fn model_info(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        crate::model_popovers::ModelInfoPopover {
            i18n: self.i18n.clone(),
            on_got_it: Self::panel_cb(cx, Self::dismiss_model_info),
            on_upgrade: Self::panel_cb(cx, |panel, cx| {
                panel.dismiss_model_info(cx);
                panel.note("notice.upgrade_later", cx);
            }),
        }
    }

    fn model_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        crate::model_popovers::ModelMenuPopover {
            tiers: self.tiers.clone(),
            catalog_loading: self.catalog_loading,
            max_height_px,
            ui: self.ui.clone(),
            i18n: self.i18n.clone(),
            on_select_tier: Self::panel_arg_cb(cx, |panel, pick, cx| {
                if panel.agent.turn_status().is_busy() {
                    return;
                }
                cx.emit(StudioEvent::TierSelected(pick));
                panel.close_all_popovers();
                cx.notify();
            }),
            on_refresh_models: Self::panel_cb(cx, |_panel, cx| {
                cx.emit(StudioEvent::RefreshModels);
            }),
        }
    }

    fn close_memory_submenu(&mut self, cx: &mut Context<'_, Self>) {
        if self.popover == ActivePopover::MemoryPicker {
            self.open_popover(ActivePopover::AddMenu);
            self.sync_dialogue_memory_popovers(cx);
            cx.notify();
        }
    }

    fn add_menu_with_memory(
        &self,
        height: f32,
        rtl: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let panel = cx.entity().downgrade();
        // One hit area bridges the gap and keeps outside clicks scoped to both menus.
        let mut menus = gpui::div()
            .id("composer-add-menus")
            // Typing into the picker must not synthesize a pointer leave.
            .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
            .flex()
            .items_end()
            .gap(gpui::px(4.))
            .when(rtl, gpui::Styled::flex_row_reverse)
            .on_hover(move |hovered, _, cx| {
                if !*hovered {
                    let _ = panel.update(cx, Self::close_memory_submenu);
                }
            })
            .child(self.add_menu_popover(height, cx));
        if self.popover == ActivePopover::MemoryPicker {
            let selected_ids = self
                .composer
                .read(cx)
                .memory_preview_entries()
                .iter()
                .map(|entry| entry.item_id.clone())
                .collect();
            let picker = crate::dialogue_memory::DialogueMemoryController::render_picker_popover(
                &self.dialogue_memory, &selected_ids, height, &self.i18n, self.theme, cx,
            );
            menus = menus.child(
                gpui::div()
                    .id("memory-submenu-focus")
                    .when_some(
                        self.ui.overlays.read(cx).popup_focus(),
                        |panel, focus| panel.track_focus(&focus).tab_stop(true),
                    )
                    .child(picker),
            );
        }
        menus.into_any_element()
    }

    fn add_menu_popover(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> flowy_composer::AddMenuPopover {
        let mounted_skill_ids = self.composer.read(cx).mounted_skill_ids(cx);
        let panel_handle = cx.entity().downgrade();
        let on_action: flowy_composer::AddMenuActionHandler =
            Arc::new(move |action, window, cx| {
                let _ = panel_handle.update(cx, |panel, cx| match action {
                    flowy_composer::AddMenuAction::PickLocalFiles => {
                        panel.close_all_popovers();
                        panel.pick_composer_local_files(cx);
                    }
                    flowy_composer::AddMenuAction::OpenWorkspacePicker => {
                        panel.open_popover(ActivePopover::WorkspacePicker);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    flowy_composer::AddMenuAction::OpenMentionContext => {
                        panel.open_composer_mention_trigger(window, cx);
                    }
                    flowy_composer::AddMenuAction::OpenMemoryPicker => {
                        if panel.popover != ActivePopover::AddMenu {
                            return;
                        }
                        panel.sync_dialogue_memory_context(false, cx);
                        panel.open_popover(ActivePopover::MemoryPicker);
                        panel.sync_dialogue_memory_popovers(cx);
                        cx.notify();
                    }
                    flowy_composer::AddMenuAction::CloseMemoryPicker => {
                        panel.close_memory_submenu(cx);
                    }
                    flowy_composer::AddMenuAction::OpenSkillsPage => {
                        panel.close_memory_submenu(cx);
                        panel.add_menu_page = super::AddMenuPage::Skills;
                        cx.notify();
                    }
                    flowy_composer::AddMenuAction::BackToRoot => {
                        panel.add_menu_page = super::AddMenuPage::Root;
                        cx.notify();
                    }
                    flowy_composer::AddMenuAction::MountSkill(skill_ref) => {
                        panel.mount_composer_skill(skill_ref, window, cx);
                        cx.notify();
                    }
                    flowy_composer::AddMenuAction::ToggleSemanticVerify => {
                        panel.toggle_semantic_verify(cx);
                    }
                });
            });
        flowy_composer::AddMenuPopover::new(
            self.add_menu_page,
            max_height_px,
            self.i18n.clone(),
            self.installed_skills.clone(),
            mounted_skill_ids,
            self.agent.semantic_verify_enabled(),
            on_action,
        )
        .with_workspace_picker(
            self.composer.read(cx).workspace_picker_anchor()
                == Some("composer-add-trigger"),
        )
        .with_memory_picker(
            self.composer.read(cx).memory_picker_count(),
            self.popover == ActivePopover::MemoryPicker,
        )
    }

    pub(crate) fn studio_shell(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let top_bar = (!self.host_owns_shell_top_bar
            || self.surface == StudioSurface::Board)
            .then(|| self.studio_top_bar(window, cx).into_any_element());
        // The plain status line has no action. Put the confirm button on the
        // same line the user already reads, including Home and Board.
        let notice_banner = self.route_confirmation_notice(cx).or_else(|| {
            self.render_notice_banner()
                .map(IntoElement::into_any_element)
        });
        let content = match self.surface {
            StudioSurface::Home => {
                self.home_stage(window, cx).into_any_element()
            }
            StudioSurface::Chat => self.chat_canvas(cx).into_any_element(),
            StudioSurface::Board => self.board.clone().into_any_element(),
        };
        let drawer = (surface_supports_drawer(self.surface)
            && self.drawer.read(cx).is_open())
        .then(|| self.drawer.clone().into_any_element());
        let drawer_overlay =
            crate::drawer::should_drawer_overlay(self.workspace_width_px);
        let popover = if self.has_board_drawer() {
            None
        } else {
            self.render_active_popover(window, self.i18n.locale().is_rtl(), cx)
        };
        let resize_capture = self.drawer.read(cx).is_resizing().then(|| {
            flowy_ui::panel_resize_capture(
                cx.listener(|panel, event, _, cx| {
                    panel
                        .drawer
                        .update(cx, |d, cx| d.update_drawer_resize(event, cx));
                }),
                cx.listener(|panel, _event, _, cx| {
                    panel.drawer.update(
                        cx,
                        crate::drawer::WorkbenchDrawer::finish_drawer_resize,
                    );
                }),
            )
            .into_any_element()
        });
        let weak_panel = cx.entity().downgrade();
        render_studio_workspace_frame(
            StudioWorkspaceFrame {
                top_bar,
                notice_banner,
                content,
                drawer,
                drawer_overlay,
                popover,
                resize_capture,
                theme: self.theme,
            },
            move |bounds, cx| {
                let next_w = f32::from(bounds.size.width);
                let next_h = f32::from(bounds.size.height);
                if next_w >= 200.0 || next_h >= 120.0 {
                    let _ = weak_panel.update(cx, |panel, cx| {
                        let crossed_overlay =
                            crate::drawer::should_drawer_overlay(
                                panel.workspace_width_px,
                            ) != crate::drawer::should_drawer_overlay(next_w);
                        let w_changed = next_w >= 200.0
                            && ((panel.workspace_width_px - next_w).abs()
                                > 2.0
                                || crossed_overlay);
                        if w_changed {
                            panel.workspace_width_px = next_w;
                            panel
                                .drawer
                                .update(cx, |d, _| d.bump_width_spring_epoch());
                        }
                        let h_changed = next_h >= 120.0
                            && (panel.workspace_height_px - next_h).abs() > 2.0;
                        if h_changed {
                            panel.workspace_height_px = next_h;
                        }
                        if w_changed || h_changed {
                            cx.notify();
                        }
                    });
                }
            },
        )
    }

    fn composer_popover_box(
        &self,
        id: &'static str,
        anchor: &'static str,
        missing_override: bool,
        max_h_cap: f32,
        cx: &Context<'_, Self>,
        build: impl FnOnce(f32) -> AnyElement,
    ) -> AnyElement {
        let ws_h = self.workspace_height_px;
        let rtl = self.i18n.locale().is_rtl();
        let max_h =
            composer_popover_max_height(&self.ui, anchor, ws_h, max_h_cap, cx);
        composer_trigger_popover_above(
            id,
            anchor,
            missing_override,
            ws_h,
            max_h_cap,
            build(max_h),
            rtl,
            &self.ui,
            self.theme,
            cx,
        )
    }

    fn permission_mode_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let auto_label = self.t("permission.smart_approval");
        let full_label = self.t("chat.full_access");
        let auto_hint = self.t("permission.smart_approval_hint");
        let full_hint = self.t("permission.full_access_hint");
        let effective = self
            .agent
            .active_session_id()
            .as_deref()
            .map_or(flowy_agent::PermissionMode::Auto, |sid| {
                self.agent.session_effective_permission_mode(sid)
            });
        let choose_auto = cx.listener(|panel, _, _, cx| {
            panel
                .request_permission_mode(flowy_agent::PermissionMode::Auto, cx);
        });
        let choose_full = cx.listener(|panel, _, _, cx| {
            panel.request_permission_mode(
                flowy_agent::PermissionMode::FullAccess,
                cx,
            );
        });
        crate::menus::popover_card("permission-mode-card", 280., 6., 4., theme)
            .max_h(gpui::px(max_height_px))
            .child(self.permission_mode_row(
                "permission-mode-auto",
                auto_label,
                auto_hint,
                !effective.is_full_access(),
                choose_auto,
            ))
            .child(self.permission_mode_row(
                "permission-mode-full",
                full_label,
                full_hint,
                effective.is_full_access(),
                choose_full,
            ))
    }

    fn permission_mode_row(
        &self,
        id: &'static str,
        label: String,
        hint: String,
        selected: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        let bg = if selected {
            theme.selected_bg()
        } else {
            theme.card()
        };
        theme::interactive(id, label.clone(), &theme)
            .w_full()
            .px(theme.space(8.))
            .py(theme.space(6.))
            .rounded(theme.radius_control())
            .bg(bg)
            .cursor_pointer()
            .when(!selected, |row| {
                row.hover(|style| style.bg(theme.hover_bg()))
            })
            .on_click(on_click)
            .flex()
            .flex_col()
            .gap(gpui::px(2.))
            .child(
                gpui::div()
                    .text_size(self.theme.caption_size())
                    .text_color(if selected {
                        theme.selected_ink()
                    } else {
                        theme.ink()
                    })
                    .child(label),
            )
            .child(
                gpui::div()
                    .text_size(self.theme.caption_size())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(hint),
            )
    }

    fn full_access_confirm(&self, cx: &Context<'_, Self>) -> AnyElement {
        let cancel = cx.listener(|panel, _, _, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        let confirm = cx.listener(|panel, _, _, cx| {
            panel.confirm_full_access(cx);
        });
        theme::ModalShell::new(
            "full-access-confirm-card",
            self.t("permission.full_access_confirm_title"),
        )
        .layer_id("full-access-confirm-layer")
        .size(theme::ModalSize::Compact)
        .title(self.t("permission.full_access_confirm_title"))
        .body(
            gpui::div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(8.))
                .child(
                    gpui::div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(self.t("permission.full_access_confirm_body")),
                )
                .child(
                    gpui::div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(
                            self.t("permission.full_access_confirm_protected"),
                        ),
                ),
        )
        .footer_leading(
            theme::Button::new("full-access-cancel", self.t("more.cancel"))
                .secondary()
                .on_click(cancel),
        )
        .footer(
            theme::Button::new(
                "full-access-confirm",
                self.t("permission.enable"),
            )
            .primary()
            .on_click(confirm),
        )
        .render(&self.theme, &self.ui, cx)
    }

    fn render_active_popover(
        &self,
        window: &mut Window,
        rtl: bool,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let drawer_active = surface_supports_drawer(self.surface)
            && self.drawer.read(cx).is_open();
        let (id, anchor, above, body) = match self.popover {
            ActivePopover::PermissionMode => {
                return Some(self.composer_popover_box(
                    "permission-mode-menu",
                    "composer-permission-trigger",
                    false,
                    280.0,
                    cx,
                    |h| self.permission_mode_menu(h, cx).into_any_element(),
                ));
            }
            ActivePopover::FullAccessConfirm => {
                return Some(self.full_access_confirm(cx));
            }
            ActivePopover::ModelMenu => {
                return Some(self.composer_popover_box(
                    "model-list",
                    "composer-model-trigger",
                    false,
                    320.0,
                    cx,
                    |h| self.model_menu(h, cx).into_any_element(),
                ));
            }
            ActivePopover::AddMenu | ActivePopover::MemoryPicker => {
                return Some(self.composer_popover_box(
                    self.popover.scope()?,
                    "composer-add-trigger",
                    false,
                    320.0,
                    cx,
                    |h| self.add_menu_with_memory(h, rtl, cx),
                ));
            }
            ActivePopover::WorkspacePicker => {
                return Some(self.composer_popover_box(
                    "composer-workspace-picker",
                    self.composer.read(cx).workspace_picker_anchor()?,
                    false,
                    300.0,
                    cx,
                    |h| self.workspace_picker_menu(h, cx).into_any_element(),
                ));
            }
            ActivePopover::EnvStatus | ActivePopover::Credits => {
                return (!self.host_owns_global_popovers)
                    .then(|| self.render_global_status_popover(window, cx))
                    .flatten();
            }
            ActivePopover::ModelInfo => (
                "model-info",
                "composer-model-trigger",
                true,
                self.model_info(cx).into_any_element(),
            ),
            ActivePopover::BgTasks => (
                "bg-tasks-popover",
                "bg-tasks-trigger",
                true,
                self.router_bg_tasks_popover(cx).into_any_element(),
            ),
            ActivePopover::StopTasks => (
                "stop-tasks-popover",
                "composer-stop-trigger",
                true,
                self.composer_stop_tasks_popover(cx).into_any_element(),
            ),
            ActivePopover::Automations => (
                "conversation-automations-popover",
                "conversation-automations-trigger",
                false,
                self.conversation_automations_popover(cx).into_any_element(),
            ),
            ActivePopover::BoardScope => (
                "board-scope-menu",
                "board-scope-trigger",
                false,
                self.board.update(cx, |board, cx| {
                    board.render_scope_popover(cx).into_any_element()
                }),
            ),
            ActivePopover::DrawerDiagCopy if drawer_active => (
                "drawer-diag-copy-menu",
                "drawer-diag-copy-trigger",
                false,
                self.drawer.update(cx, |d, cx| {
                    d.drawer_diag_copy_menu(cx).into_any_element()
                }),
            ),
            ActivePopover::DrawerDiagCopy => {
                return None;
            }
            ActivePopover::MatterSelector
                if self.surface == StudioSurface::Chat =>
            {
                let selected_count =
                    self.composer.read(cx).memory_preview_entries().len();
                (
                    crate::dialogue_memory::MATTER_SELECTOR_POPOVER_ID,
                    crate::dialogue_memory::MATTER_SELECTOR_ANCHOR_ID,
                    false,
                    crate::dialogue_memory::DialogueMemoryController::render_selector_popover(
                        &self.dialogue_memory,
                        selected_count,
                        &self.i18n,
                        self.theme,
                        cx,
                    ),
                )
            }
            ActivePopover::None | ActivePopover::MatterSelector => return None,
        };
        let wrapped = if above {
            theme::popover_above(id, anchor, body, &self.ui, window, cx, rtl)
                .into_any_element()
        } else {
            theme::popover(id, anchor, body, &self.ui, window, cx, rtl)
                .into_any_element()
        };
        Some(wrapped)
    }

    /// Shared anchor for hosted and standalone chat. Only show scoped tasks.
    pub fn conversation_automations_trigger(
        &self,
        weak: gpui::WeakEntity<Self>,
    ) -> Option<AnyElement> {
        if self.surface != StudioSurface::Chat
            || self.conversation_automations.is_empty()
        {
            return None;
        }
        Some(
            ConversationAutomationsTrigger::new(
                self.conversation_automations.clone(),
                self.popover == ActivePopover::Automations,
                self.ui.clone(),
                self.i18n.clone(),
                Arc::new(move |_, cx| {
                    let _ = weak.update(cx, |panel, cx| {
                        panel.toggle_popover(ActivePopover::Automations);
                        cx.notify();
                    });
                }),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn conversation_automations_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        ConversationAutomationsPopover::new(
            self.conversation_automations.clone(),
            self.i18n.clone(),
            Self::panel_arg_cb(cx, |panel, action, cx| {
                if matches!(
                    action,
                    crate::AutomationUiAction::DismissReview(_)
                        | crate::AutomationUiAction::StartupSettings
                ) {
                    panel.popover = ActivePopover::None;
                    cx.notify();
                }
                cx.emit(StudioEvent::Automation(Box::new(action)));
            }),
        )
    }

    /// Re-projects the active session's verification banner and drawer WAL undo targets asynchronously.
    pub fn refresh_verify_summary(&mut self, cx: &mut Context<'_, Self>) {
        let session = self.agent.active_session_id();
        self.verify_summary_refresh.schedule(
            &self.agent,
            session.as_deref(),
            &self.feed,
            &self.drawer,
            cx,
        );
    }

    /// Propagates mutation-undo in-flight state to both chat feed and drawer.
    pub fn set_verify_undo_in_flight(
        &mut self,
        in_flight: bool,
        cx: &mut Context<'_, Self>,
    ) {
        crate::feed::VerifySummaryRefreshSlot::set_undo_in_flight(
            in_flight,
            &self.feed,
            &self.drawer,
            cx,
        );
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
        let empty_followups: Arc<[crate::composer::QueuedFollowupBannerItem]> =
            Arc::from([]);
        let queued_followups = if self.work_stage.is_active() {
            &empty_followups
        } else {
            &self.cached_queued_followups
        };
        let mut composer_state =
            build_composer_view_state(ComposerStateInputs {
                stop_targets: &active_sid
                    .as_deref()
                    .map_or_default(|sid| self.displayed_stop_targets(sid)),
                active_sid: active_sid.as_deref(),
                hosted_chat: self.host_owns_shell_top_bar
                    && self.surface == StudioSurface::Chat
                    && !self.work_stage.is_active(),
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
                add_menu_open: self.is_add_menu_open(),
                permission_menu_open: self.is_permission_menu_open(),
                show_memory_picker_button: !self.work_stage.is_active()
                    && self.dialogue_memory.read(cx).is_available_for_ui(),
                show_send_with_memory: !self.work_stage.is_active()
                    && self.surface == StudioSurface::Chat
                    && active_sid.is_some()
                    && self.dialogue_memory.read(cx).is_available_for_ui()
                    && self.agent.current_config().uses_live(),
                memory_preview_notice: (!self.work_stage.is_active())
                    .then(|| self.dialogue_memory.read(cx).preview_notice())
                    .flatten(),
                installed_skills: &self.installed_skills,
                deliverables: &self.cached_mention_deliverables,
                threads: &self.cached_mention_threads,
                knowledge: &self.knowledge_catalog,
                opuses: &self.opus_mentions,
                sent_prompt_history: &self.cached_sent_prompts,
                active_quote: self.active_quote.as_ref(),
                revision_target: self.revision_target.as_ref(),
                queued_followups,
                recoverable_home_draft_excerpt: recoverable_home_draft_excerpt
                    .as_deref(),
                router_context_report,
            });
        if let Some(key) = self.work_stage_draft_key() {
            composer_state.active_session_id = Some(key);
        }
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
        if self.drawer.read(cx).is_open() {
            self.sync_drawer_host_quiet(cx);
        }
        self.drawer
            .update(cx, |d, cx| d.apply_drawer_search_pending(window, cx));
        let selector_open = self.popover == ActivePopover::MatterSelector;
        let picker_open = self.popover == ActivePopover::MemoryPicker;
        if !self
            .dialogue_memory
            .read(cx)
            .popover_visibility_matches(selector_open, picker_open)
        {
            self.sync_dialogue_memory_popovers(cx);
        }
        self.dialogue_memory
            .update(cx, |dm, cx| dm.apply_pending_inputs(window, cx));
        self.apply_pending_composer_inputs(window, cx);
        let _ = self.sync_active_revision_draft(cx);
        self.apply_pending_card_scroll_and_focus(window, cx);
        self.apply_pending_work_stage_scroll(window, cx);
        self.studio_shell(window, cx)
    }
}
