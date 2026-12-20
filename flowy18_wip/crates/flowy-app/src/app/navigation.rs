//! Co-planar 44px shell top bars (dock + non-studio sections) and section navigation history.

use std::rc::Rc;
use std::time::Duration;

use flowy_studio::{
    StudioPanel, StudioSurface, TaskDrawerCloseCallback, UiWindowCallback,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, Focusable, SharedString, Window, div, prelude::*,
};

use super::{FlowyApp, Screen, Section, bootstrap, settings, shell, state};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PushSectionAction {
    NoOp,
    Transition { back_entry: Section },
}

fn decide_push_section(
    current_section: Section,
    target_section: Section,
    studio_surface: StudioSurface,
) -> PushSectionAction {
    let board_desynced = current_section == Section::Board
        && studio_surface != StudioSurface::Board;
    if current_section == target_section {
        if board_desynced {
            return PushSectionAction::Transition {
                back_entry: Section::Studio,
            };
        }
        return PushSectionAction::NoOp;
    }
    let back_entry = if board_desynced && target_section != Section::Studio {
        Section::Studio
    } else {
        current_section
    };
    PushSectionAction::Transition { back_entry }
}

impl FlowyApp {
    pub(in crate::app) fn shell_nav_state(
        &self,
        cx: &Context<'_, Self>,
    ) -> theme::ShellNavState {
        let main = self.screen == Screen::Main;
        let board_desynced = self.section == Section::Board
            && self.studio.read(cx).surface != StudioSurface::Board;
        theme::ShellNavState {
            dock_visible: self.dock_visible,
            can_back: main && (!self.nav_back.is_empty() || board_desynced),
            can_forward: main && !self.nav_forward.is_empty(),
            hosted_in_caption_bar: self.custom_caption_bar,
        }
    }

    pub(in crate::app) fn sync_studio_shell_nav(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let nav = self.shell_nav_state(cx);
        self.studio.update(cx, |panel, cx| {
            panel.sync_shell_nav(nav, cx);
        });
    }

    pub(in crate::app) fn handle_shell_nav(
        &mut self,
        cmd: theme::ShellNavCommand,
        cx: &mut Context<'_, Self>,
    ) {
        match cmd {
            theme::ShellNavCommand::ToggleDock => self.toggle_dock(cx),
            theme::ShellNavCommand::OpenSearch => self.open_search(cx),
            theme::ShellNavCommand::Back => self.navigate_back(cx),
            theme::ShellNavCommand::Forward => self.navigate_forward(cx),
        }
    }

    pub(in crate::app) fn window_caption_bar(
        &self,
        _cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let is_login = self.screen == Screen::Login;
        theme::WindowCaptionBar::new(
            "window-caption-bar",
            theme::WindowCaptionLabels {
                minimize: self.t("titlebar.minimize").into(),
                maximize: self.t("titlebar.maximize").into(),
                restore: self.t("titlebar.restore").into(),
                close: self.t("titlebar.close").into(),
            },
        )
        .on_close(move |window, cx| {
            bootstrap::handle_main_window_close(is_login, window, cx);
        })
        .debug_selector("window-caption-bar")
    }

    pub(in crate::app) fn section_top_bar(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        center_trailing: Option<AnyElement>,
        _cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let title = title.into();
        let center = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(theme::top_bar_title(title, &self.theme))
            .when_some(center_trailing, |row, extra| {
                row.child(div().flex_1().min_w_0()).child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .occlude()
                        .child(extra),
                )
            });

        theme::TopBar::new(id)
            .surface(theme::TopBarSurface::Canvas)
            .center(center)
            .debug_selector(id)
    }

    pub(in crate::app) fn toggle_tasks_drawer(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != Screen::Main {
            return;
        }
        let opening = !self.tasks_drawer_open;
        self.prepare_dock_popover_toggle(cx);
        self.user_menu = false;
        self.notifications.set_popover_open(false);
        self.tasks_drawer_open = opening;
        if !opening {
            self.tasks_drawer_show_all = false;
            self.tasks_drawer_page_limit = 50;
        }
        if opening && self.studio.read(cx).is_drawer_overlay() {
            self.studio.update(cx, StudioPanel::close_drawer_from_host);
        }
        cx.notify();
    }

    pub(in crate::app) fn close_tasks_drawer(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.tasks_drawer_open {
            return;
        }
        self.tasks_drawer_open = false;
        self.tasks_drawer_show_all = false;
        self.tasks_drawer_page_limit = 50;
        cx.notify();
    }

    pub(in crate::app) fn render_tasks_drawer_popover(
        &self,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let show_all = self.tasks_drawer_show_all;
        let page_limit = self.tasks_drawer_page_limit;
        let weak_toggle = cx.entity().downgrade();
        let on_toggle_all: UiWindowCallback = Rc::new(move |_window, cx| {
            let _ = weak_toggle.update(cx, |app, cx| {
                app.tasks_drawer_show_all = !app.tasks_drawer_show_all;
                if !app.tasks_drawer_show_all {
                    app.tasks_drawer_page_limit = 50;
                }
                cx.notify();
            });
        });
        let weak_more = cx.entity().downgrade();
        let on_load_more: UiWindowCallback = Rc::new(move |_window, cx| {
            let _ = weak_more.update(cx, |app, cx| {
                app.tasks_drawer_page_limit =
                    app.tasks_drawer_page_limit.saturating_add(50);
                cx.notify();
            });
        });
        let weak_close = cx.entity().downgrade();
        let on_close: TaskDrawerCloseCallback =
            Rc::new(move |focus_studio, _window, cx| {
                let _ = weak_close.update(cx, |app, cx| {
                    app.close_tasks_drawer(cx);
                    if focus_studio {
                        app.updates.return_snapshot = None;
                        app.push_section(Section::Studio, cx);
                    }
                });
            });
        self.studio.update(cx, |panel, cx| {
            panel.render_task_drawer_popover(
                show_all,
                page_limit,
                on_toggle_all,
                on_load_more,
                on_close,
                cx,
            )
        })
    }

    pub(in crate::app) fn render_shell_top_bar(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        use shell::shell_top_bar::{
            PrimaryNavTab, ShellTopBarActionHandler, ShellTopBarLabels,
            ShellTopBarProps, is_narrow_nav, render_shell_top_bar,
        };
        let (
            running_count,
            waiting_count,
            in_studio_chat,
            in_work,
            can_fold_section,
            deliverables_open,
            deliverable_count,
            env_needs_attention,
        ) = {
            let studio = self.studio.read(cx);
            let (running, waiting, _) = studio.task_drawer_badge_counts();
            let in_studio_chat = self.section == Section::Studio
                && studio.surface != StudioSurface::Board;
            let in_work = in_studio_chat && studio.is_work_stage_active();
            (
                running,
                waiting,
                in_studio_chat,
                in_work,
                studio.cached_can_fold_current_section(),
                studio.is_drawer_open(cx),
                studio.host_deliverable_count(cx),
                studio.host_env_needs_attention(),
            )
        };
        let user_initial: SharedString = self
            .auth
            .read(cx)
            .session()
            .map_or_else(
                || self.t("dock.user_fallback"),
                |session| session.display_name.clone(),
            )
            .chars()
            .next()
            .unwrap_or('F')
            .to_string()
            .into();
        let deliverables_a11y = if deliverable_count > 0 {
            let count = deliverable_count.to_string();
            self.tf("studio.deliverables_count", &[("count", count.as_str())])
        } else {
            self.t("chat.deliverables")
        };
        let weak = cx.entity().downgrade();
        let on_action: ShellTopBarActionHandler =
            Rc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.handle_shell_top_bar_action(action, cx);
                });
            });
        render_shell_top_bar(ShellTopBarProps {
            active_tab: PrimaryNavTab::from_section(self.section),
            tasks_drawer_open: self.tasks_drawer_open,
            running_count,
            waiting_count,
            show_fold_section: in_studio_chat && !in_work,
            can_fold_section,
            show_return_to_router: in_work,
            show_deliverables_toggle: in_studio_chat,
            deliverables_open,
            deliverable_count,
            user_initial,
            user_menu_open: self.user_menu,
            unread_notifications: self.notifications.unread_count(),
            env_needs_attention,
            narrow_nav: is_narrow_nav(self.shell_width_px),
            draggable: !self.custom_caption_bar,
            macos_leading_inset: cfg!(target_os = "macos")
                && !self.custom_caption_bar,
            rtl: self.i18n.locale().is_rtl(),
            labels: ShellTopBarLabels {
                tasks: self.t("dock.tasks").into(),
                tasks_running_a11y: self.t("chat.bg_task_running").into(),
                tasks_waiting_a11y: self
                    .t("chat.status_waiting_for_user")
                    .into(),
                search: self.t("titlebar.search").into(),
                chat: self.t("dock.chat").into(),
                memory: self.t("dock.memory").into(),
                library: self.t("dock.library").into(),
                ai_hardware: self.t("dock.ai_hardware").into(),
                fold_section: self.t("chat.fold_section").into(),
                return_to_router: self.t("work_stage.back_to_router").into(),
                deliverables: self.t("chat.deliverables").into(),
                deliverables_a11y: deliverables_a11y.into(),
                user_menu: self.t("dock.user_fallback").into(),
            },
            theme: self.theme,
            ui: &self.ui,
            on_action,
        })
    }

    fn handle_shell_top_bar_action(
        &mut self,
        action: shell::shell_top_bar::ShellTopBarAction,
        cx: &mut Context<'_, Self>,
    ) {
        use shell::shell_top_bar::{
            PrimaryNavTab as Tab, ShellTopBarAction as A,
        };
        match action {
            A::ToggleTasksDrawer => self.toggle_tasks_drawer(cx),
            A::OpenSearch => self.open_search(cx),
            A::SelectTab(Tab::Chat) => {
                self.select_navigation("chat", Section::Studio, cx);
            }
            A::SelectTab(Tab::Memory) => {
                self.select_navigation("memory", Section::More, cx);
            }
            A::SelectTab(Tab::Library) => {
                self.select_navigation("library", Section::Library, cx);
            }
            A::SelectTab(Tab::AiHardware) => {
                self.select_navigation("ai-hardware", Section::AiHardware, cx);
            }
            A::FoldSection => {
                self.close_dock_popovers();
                self.studio.update(cx, |panel, cx| {
                    let _ = panel.fold_current_section(cx);
                });
                cx.notify();
            }
            A::ReturnToRouter => {
                self.close_dock_popovers();
                self.studio
                    .update(cx, StudioPanel::return_to_router_from_host);
                cx.notify();
            }
            A::ToggleDeliverables => {
                let will_open = !self.studio.read(cx).is_drawer_open(cx);
                if will_open && self.studio.read(cx).is_drawer_overlay() {
                    self.close_dock_popovers();
                }
                self.studio
                    .update(cx, StudioPanel::toggle_deliverables_from_host);
                cx.notify();
            }
            A::ToggleUserMenu => self.toggle_user_menu(cx),
        }
    }

    pub(in crate::app) fn toggle_dock(&mut self, cx: &mut Context<'_, Self>) {
        self.toggle_tasks_drawer(cx);
    }

    pub(in crate::app) fn open_search(&mut self, cx: &mut Context<'_, Self>) {
        if self.screen != Screen::Main {
            return;
        }
        self.open_quick_search(cx);
    }

    pub(in crate::app) fn navigate_back(&mut self, cx: &mut Context<'_, Self>) {
        self.updates.return_snapshot = None;
        self.sync_section_from_studio(cx);
        if self.screen == Screen::Main
            && self.section == Section::More
            && self.memory_return_context.is_some()
            && self.nav_back.last() == Some(&Section::Studio)
        {
            self.nav_forward.push(self.section);
            self.return_from_memory_management(cx);
            return;
        }
        let Some(previous) = self.nav_back.pop() else {
            return;
        };
        self.nav_forward.push(self.section);
        self.apply_section(previous, cx);
    }

    pub(in crate::app) fn navigate_forward(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.updates.return_snapshot = None;
        let Some(next) = self.nav_forward.pop() else {
            return;
        };
        let back_entry = if self.section == Section::Board
            && self.studio.read(cx).surface != StudioSurface::Board
        {
            Section::Studio
        } else {
            self.section
        };
        self.nav_back.push(back_entry);
        self.apply_section(next, cx);
    }

    pub(in crate::app) fn push_section(
        &mut self,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        let studio_surface = self.studio.read(cx).surface;
        let PushSectionAction::Transition { back_entry } =
            decide_push_section(self.section, section, studio_surface)
        else {
            return;
        };
        self.nav_back.push(back_entry);
        self.nav_forward.clear();
        self.apply_section(section, cx);
    }

    pub(in crate::app) fn on_creation_event(
        &mut self,
        event: &super::creation::CreationEvent,
        cx: &mut Context<'_, Self>,
    ) {
        self.updates.return_snapshot = None;
        match event {
            super::creation::CreationEvent::Continue(opus_id) => {
                self.opus_prompt = None;
                let opus_id = opus_id.clone();
                self.artifact_library.update(cx, |coord, cx| {
                    coord.continue_opus(&opus_id, Section::Creation, cx);
                });
            }
            super::creation::CreationEvent::SelectTier(tier) => {
                self.select_cloud_tier(*tier, cx);
            }
            super::creation::CreationEvent::Start => {
                let starter = self.t("creation.starter");
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.start_fresh_home_task(&starter, cx);
                });
            }
        }
    }

    pub(in crate::app) fn apply_section(
        &mut self,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        self.section = section;
        self.opus_watch = self.opus_watch.wrapping_add(1);
        if matches!(section, Section::Library | Section::Creation) {
            self.watch_opus_shelf(self.opus_watch, cx);
        }
        if section != Section::More {
            self.memory_return_context = None;
        }
        self.dismiss_transient_popovers(cx);
        if section == Section::Studio {
            self.notice = None;
            self.studio
                .update(cx, StudioPanel::revalidate_dialogue_memory);
        } else {
            self.studio
                .update(cx, StudioPanel::clear_isolated_memory_qa);
            self.dismiss_idle_chat_source_memory_dialog(cx);
        }
        self.sync_studio_surface(cx);
        self.sync_studio_shell_nav(cx);
        self.skills
            .update(cx, |skills, cx| skills.on_section_changed(section, cx));
        self.personalization.update(cx, |personalization, cx| {
            personalization.on_section_changed(section, cx);
        });
        cx.notify();
    }

    pub(in crate::app) fn dismiss_idle_chat_source_memory_dialog(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(
            self.active_dialog,
            state::ActiveDialog::MemoryEditor
                | state::ActiveDialog::MemoryDiscardConfirm
        ) {
            return;
        }
        let for_discard_confirm =
            self.active_dialog == state::ActiveDialog::MemoryDiscardConfirm;
        if self.personalization.update(cx, |p, cx| {
            p.dismiss_idle_chat_source_memory_editor(for_discard_confirm, cx)
        }) {
            self.active_dialog = state::ActiveDialog::None;
        }
    }

    fn watch_opus_shelf(&self, watch: u64, cx: &mut Context<'_, Self>) {
        self.artifact_library.update(cx, |coord, cx| {
            coord.refresh_opuses(cx);
        });
        let enabled = self.studio.read(cx).agent.creation_enabled();
        if !enabled {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update(cx, |app, cx| {
                    if app.opus_watch != watch
                        || !matches!(
                            app.section,
                            Section::Library | Section::Creation
                        )
                    {
                        return false;
                    }
                    app.artifact_library.update(cx, |coord, cx| {
                        coord.refresh_opuses(cx);
                    });
                    true
                });
                if !keep.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(in crate::app) fn select_navigation(
        &mut self,
        id: &str,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_dock_popovers();
        self.updates.return_snapshot = None;
        if id == "new-task" {
            self.updates.return_snapshot = None;
            self.push_section(Section::Studio, cx);
            let folded_ok = self.studio.update(cx, |panel, cx| {
                panel.open_primary_router(cx);
                panel.fold_current_section(cx).is_ok()
            });
            if folded_ok {
                self.notice = None;
                self.studio
                    .update(cx, |panel, cx| panel.set_notice(None, cx));
            }
            return;
        }
        if id == "chat" {
            self.push_section(Section::Studio, cx);
            self.studio.update(cx, StudioPanel::open_primary_router);
            return;
        }
        if id == "memory" {
            self.notice = None;
            if self.section == Section::Studio {
                self.open_memory_management_from_studio(cx);
            } else {
                self.open_memory_management(cx);
            }
            return;
        }
        if id == "personalization" {
            self.memory_return_context = None;
            self.personalization.update(
                cx,
                super::personalization::PersonalizationController::close_memory_management,
            );
        }
        if matches!(section, Section::Skills | Section::More | Section::Updates)
        {
            self.notice = None;
            if self.section == section {
                self.apply_section(section, cx);
                return;
            }
        }
        self.push_section(section, cx);
    }

    pub(in crate::app) fn updates_items(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<super::updates::UpdatesItem> {
        let studio = self.studio.read(cx);
        let read_snap = studio.read_snapshot();
        let library = self.library.read(cx);
        super::updates::collect_updates_items(
            read_snap,
            library.items(),
            &self.notifications,
            &self.i18n,
        )
    }

    pub(in crate::app) fn updates_action_handler(
        cx: &Context<'_, Self>,
    ) -> super::updates::UpdatesActionHandler {
        let weak = cx.entity().downgrade();
        Rc::new(move |action, _window, cx| {
            let _ = weak.update(cx, |app, cx| {
                app.handle_updates_action(action, cx);
            });
        })
    }

    pub(in crate::app) fn handle_updates_action(
        &mut self,
        action: super::updates::UpdatesAction,
        cx: &mut Context<'_, Self>,
    ) {
        use super::updates::UpdatesAction as A;
        match action {
            A::SetFilter(filter) => {
                if self.updates.set_filter(filter) {
                    cx.notify();
                }
            }
            A::OpenItem { item_id, target } => {
                self.activate_updates_target(item_id, target, cx);
            }
            A::OpenBoard => {
                self.push_section(Section::Board, cx);
            }
            A::ReturnToUpdates => {
                self.return_to_updates(cx);
            }
        }
    }

    pub(in crate::app) fn activate_updates_target(
        &mut self,
        item_id: String,
        target: super::updates::UpdatesTarget,
        cx: &mut Context<'_, Self>,
    ) {
        use super::updates::UpdatesTarget as T;
        self.updates.capture_return_snapshot(item_id);
        match target {
            T::Attention(nav_target) => {
                let exists = self
                    .studio
                    .read(cx)
                    .agent
                    .list_sessions()
                    .iter()
                    .any(|s| s.id == nav_target.root_session_id);
                if !exists {
                    self.updates.return_snapshot = None;
                    self.note("updates.source_missing", cx);
                    return;
                }
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_attention_target(nav_target, cx);
                });
            }
            T::Work {
                root_session_id,
                work_id,
                title,
            } => {
                let opened = self.studio.update(cx, |panel, cx| {
                    panel.open_work_in_main_stage(
                        &root_session_id,
                        &work_id,
                        title,
                        cx,
                    )
                });
                if !opened {
                    self.updates.return_snapshot = None;
                    self.note("updates.source_missing", cx);
                    return;
                }
                self.push_section(Section::Studio, cx);
            }
            T::Delivery { artifact_id, .. } => {
                let available = self
                    .library
                    .read(cx)
                    .items()
                    .iter()
                    .find(|item| item.id == artifact_id)
                    .is_some_and(|item| {
                        item.availability
                            == flowy_library::ArtifactAvailability::Available
                    });
                if !available {
                    self.updates.return_snapshot = None;
                    self.note("updates.source_missing", cx);
                    return;
                }
                self.push_section(Section::Library, cx);
                self.open_artifact_preview(&artifact_id, cx);
            }
            T::Automation {
                run_id,
                conversation_id,
                ..
            } => {
                if let Some(conv_id) = conversation_id
                    && !conv_id.trim().is_empty()
                    && self
                        .studio
                        .read(cx)
                        .agent
                        .list_sessions()
                        .iter()
                        .any(|s| s.id == conv_id)
                {
                    self.push_section(Section::Studio, cx);
                    self.studio.update(cx, |panel, cx| {
                        panel.open_session(&conv_id, cx);
                    });
                    return;
                }
                if let Some(rid) = run_id {
                    self.automations.update(cx, |rt, _| {
                        rt.set_view(flowy_studio::AutomationView::Run(rid));
                    });
                    self.push_section(Section::Automation, cx);
                    return;
                }
                self.updates.return_snapshot = None;
                self.note("updates.source_missing", cx);
            }
        }
        cx.notify();
    }

    pub(in crate::app) fn return_to_updates(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.updates.restore_from_snapshot() {
            self.push_section(Section::Updates, cx);
            cx.notify();
        }
    }

    pub(in crate::app) fn toggle_user_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_dock_popover_toggle(cx);
        self.tasks_drawer_open = false;
        self.tasks_drawer_show_all = false;
        self.tasks_drawer_page_limit = 50;
        self.notifications.set_popover_open(false);
        let opening = !self.user_menu;
        self.user_menu = opening;
        if opening && self.studio.read(cx).is_drawer_overlay() {
            self.studio.update(cx, StudioPanel::close_drawer_from_host);
        }
        cx.notify();
    }

    pub(in crate::app) fn close_user_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.user_menu {
            return;
        }
        self.user_menu = false;
        cx.notify();
    }

    pub(in crate::app) fn render_account_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> shell::account_menu_view::AccountMenuPopover {
        let session = self.auth.read(cx).session();
        let (plan_label_key, credits, env_needs_attention) = {
            let studio = self.studio.read(cx);
            (
                studio.plan.label_key(),
                studio.credits_label(),
                studio.host_env_needs_attention(),
            )
        };
        let unread_notifications = self.notifications.unread_count();
        let weak = cx.entity().downgrade();
        let on_action: shell::account_menu_view::AccountMenuActionHandler =
            Rc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.handle_account_menu_action(action, cx);
                });
            });
        shell::account_menu_view::AccountMenuPopover::from_session(
            session,
            plan_label_key,
            credits,
            self.i18n.clone(),
            self.ui.clone(),
            on_action,
        )
        .with_badges(unread_notifications, env_needs_attention)
    }

    fn handle_account_menu_action(
        &mut self,
        action: shell::account_menu_view::AccountMenuAction,
        cx: &mut Context<'_, Self>,
    ) {
        use shell::account_menu_view::AccountMenuAction as A;
        match action {
            A::Upgrade => {
                self.user_menu = false;
                self.note("notice.upgrade_later", cx);
            }
            A::OpenCredits => {
                self.user_menu = false;
                self.open_invite(cx);
            }
            A::OpenAccount => {
                self.open_settings_page(settings::Page::Account, cx);
            }
            A::OpenSettings => {
                self.open_settings_page(settings::Page::General, cx);
            }
            A::OpenPersonalization => {
                self.select_navigation("personalization", Section::More, cx);
            }
            A::OpenNotifications => {
                self.toggle_notification_popover(cx);
            }
            A::OpenUpdates => {
                self.select_navigation("updates", Section::Updates, cx);
            }
            A::OpenBoard => {
                self.select_navigation("board", Section::Board, cx);
            }
            A::OpenEnvStatus => {
                self.close_dock_popovers();
                self.prepare_dock_popover_toggle(cx);
                self.studio
                    .update(cx, StudioPanel::toggle_env_status_popover);
                cx.notify();
            }
            A::OpenHome | A::OpenDocs => {
                self.user_menu = false;
                self.note("notice.cloud_later", cx);
            }
            A::SignOut => self.sign_out(cx),
        }
    }

    pub(in crate::app) fn open_quick_search(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.active_dialog == state::ActiveDialog::QuickSearch {
            self.active_dialog = state::ActiveDialog::None;
            self.quick_search.reset();
            cx.notify();
            return;
        }
        self.quick_search.reset();
        self.set_input_text(&self.quick_search.query, "", cx);
        // Do NOT manually focus `query` before `OverlayHost::set_modal` runs in
        // `render`: `OverlayHost` captures the prior focus handle for Escape
        // restore and automatically focuses the dialog's first input via
        // `focus_after_paint -> cycle_within`.
        self.activate_dialog(state::ActiveDialog::QuickSearch, cx);
    }

    pub(in crate::app) fn set_quick_search_scope(
        &mut self,
        scope: shell::quick_search::SearchScope,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let focus = self.quick_search.query.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        if self.quick_search.set_scope(scope) {
            self.schedule_quick_search_refresh(cx);
            cx.notify();
        }
    }

    pub(in crate::app) fn cycle_quick_search_scope(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let next = self.quick_search.scope.step(delta);
        self.set_quick_search_scope(next, window, cx);
    }

    pub(in crate::app) fn move_quick_search_selection(
        &mut self,
        delta: isize,
        cx: &mut Context<'_, Self>,
    ) {
        self.quick_search.move_selection_cached(delta);
        cx.notify();
    }

    pub(in crate::app) fn confirm_quick_search(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.is_quick_search_cache_aligned(cx) {
            self.schedule_quick_search_refresh(cx);
            return;
        }
        if let Some(target) = self.quick_search.selected_target_cached() {
            self.activate_quick_search_target(target, cx);
        }
    }

    /// Validates that cached Quick Search rows still belong to the live hard
    /// boundary (`query` / `scope` / `locale` / app + agent service epochs).
    /// Shared by keyboard confirm and mouse row activation so clicking a
    /// rendered row can never bypass the epoch/query fence.
    pub(in crate::app) fn is_quick_search_cache_aligned(
        &self,
        cx: &Context<'_, Self>,
    ) -> bool {
        let query = self.quick_search.query.read(cx).value().trim().to_owned();
        let agent_service_epoch = self.studio.read(cx).agent.service_epoch();
        self.quick_search.cached_key.as_ref().is_some_and(|key| {
            key.query == query
                && key.scope == self.quick_search.scope
                && key.locale == self.i18n.locale()
                && key.service_epoch == self.service_epoch
                && key.agent_service_epoch == agent_service_epoch
        })
    }

    pub(in crate::app) fn activate_quick_search_target(
        &mut self,
        target: shell::quick_search::SearchTarget,
        cx: &mut Context<'_, Self>,
    ) {
        use shell::quick_search::SearchTarget as T;
        self.active_dialog = state::ActiveDialog::None;
        self.quick_search.reset();
        self.updates.return_snapshot = None;
        match target {
            T::Session(session_id) => {
                let exists = self
                    .studio
                    .read(cx)
                    .agent
                    .list_sessions()
                    .iter()
                    .any(|session| session.id == session_id);
                if !exists {
                    self.note("library.source.unavailable", cx);
                    return;
                }
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&session_id, cx);
                });
            }
            T::Artifact(artifact_id) => {
                let exists = self
                    .library
                    .read(cx)
                    .items()
                    .iter()
                    .any(|item| item.id == artifact_id);
                if !exists {
                    self.note("library.source.unavailable", cx);
                    return;
                }
                self.push_section(Section::Library, cx);
                self.open_artifact_preview(&artifact_id, cx);
            }
            T::Skill => self.push_section(Section::Skills, cx),
            T::NavigateBoard => self.push_section(Section::Board, cx),
            T::NavigateLibrary => self.push_section(Section::Library, cx),
            T::Work {
                root_session_id,
                work_id,
                title,
            } => {
                let opened = self.studio.update(cx, |panel, cx| {
                    panel.open_work_in_main_stage(
                        &root_session_id,
                        &work_id,
                        title,
                        cx,
                    )
                });
                if opened {
                    self.push_section(Section::Studio, cx);
                } else if self.notice.is_none() && !self.storage_error {
                    self.note("library.source.unavailable", cx);
                }
            }
            T::Message {
                session_id,
                root_session_id,
                work_id,
                anchor,
                fold_boundary_id,
                title: _,
            } => {
                let res = self.studio.update(cx, |panel, cx| {
                    panel.open_message_in_session(
                        &session_id,
                        Some(&root_session_id),
                        work_id.as_deref(),
                        anchor,
                        fold_boundary_id.as_deref(),
                        cx,
                    )
                });
                match res {
                    Ok(()) => self.push_section(Section::Studio, cx),
                    Err(err) => self.note(err, cx),
                }
            }
            T::FoldSection => {
                self.push_section(Section::Studio, cx);
                let res = self.studio.update(cx, |panel, cx| {
                    panel.open_primary_router(cx);
                    panel.fold_current_section(cx)
                });
                if let Err(err) = res {
                    self.note(err, cx);
                }
            }
        }
        cx.notify();
    }

    fn current_quick_search_key(
        &self,
        cx: &Context<'_, Self>,
    ) -> shell::quick_search::QuickSearchCacheKey {
        let query = self.quick_search.query.read(cx).value().trim().to_owned();
        let agent = &self.studio.read(cx).agent;
        let agent_service_epoch = agent.service_epoch();
        let agent_revision = agent.search_revision();
        shell::quick_search::QuickSearchCacheKey {
            query,
            scope: self.quick_search.scope,
            locale: self.i18n.locale(),
            service_epoch: self.service_epoch,
            agent_service_epoch,
            agent_revision,
            library_revision: self.quick_search.library_revision,
            skills_revision: self.quick_search.skills_revision,
        }
    }

    pub(in crate::app) fn maybe_refresh_quick_search(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        if self.active_dialog == state::ActiveDialog::QuickSearch {
            self.schedule_quick_search_refresh(cx);
        }
    }

    pub(in crate::app) fn schedule_quick_search_refresh(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        if self.active_dialog != state::ActiveDialog::QuickSearch {
            self.quick_search.cancel_in_flight();
            return;
        }
        let key = self.current_quick_search_key(cx);
        if self.quick_search.cached_key.as_ref() == Some(&key)
            && self.quick_search.pending_key.is_none()
        {
            return;
        }
        if self.quick_search.pending_key.as_ref() == Some(&key) {
            return;
        }
        if let Some(cached) = self.quick_search.cached_key.as_ref()
            && cached.same_boundary(&key)
        {
            self.schedule_quick_search_coalesced_refresh(cx);
            return;
        }
        self.start_quick_search_refresh(key, cx);
    }

    /// Coalesces data-revision-only refreshes (e.g. a newly committed reply)
    /// behind a ≥150ms timer so already-committed rows stay usable and a
    /// stream of writes cannot trigger back-to-back search loops.
    fn schedule_quick_search_coalesced_refresh(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        const QUICK_SEARCH_REVISION_COALESCE: Duration =
            Duration::from_millis(150);
        if self.quick_search.refresh_throttle_pending {
            return;
        }
        self.quick_search.refresh_throttle_pending = true;
        self.quick_search.refresh_throttle_token =
            self.quick_search.refresh_throttle_token.wrapping_add(1);
        let token = self.quick_search.refresh_throttle_token;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(QUICK_SEARCH_REVISION_COALESCE)
                .await;
            let _ = weak.update(cx, |app, cx| {
                if app.quick_search.refresh_throttle_token != token {
                    return;
                }
                app.quick_search.refresh_throttle_pending = false;
                if app.active_dialog != state::ActiveDialog::QuickSearch {
                    return;
                }
                let key = app.current_quick_search_key(cx);
                if app.quick_search.pending_key.as_ref() == Some(&key)
                    || (app.quick_search.cached_key.as_ref() == Some(&key)
                        && app.quick_search.pending_key.is_none())
                {
                    return;
                }
                app.start_quick_search_refresh(key, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_quick_search_refresh(
        &mut self,
        key: shell::quick_search::QuickSearchCacheKey,
        cx: &Context<'_, Self>,
    ) {
        self.quick_search.refresh_throttle_pending = false;
        self.quick_search.refresh_throttle_token =
            self.quick_search.refresh_throttle_token.wrapping_add(1);
        self.quick_search.request_seq =
            self.quick_search.request_seq.wrapping_add(1);
        let seq = self.quick_search.request_seq;
        self.quick_search.pending_key = Some(key.clone());

        let scope = key.scope;
        let query = key.query.clone();
        let service_epoch = key.service_epoch;
        let agent = self.studio.read(cx).agent.clone();
        let library_items = if matches!(
            scope,
            shell::quick_search::SearchScope::All
                | shell::quick_search::SearchScope::Library
        ) {
            self.library.read(cx).items().to_vec()
        } else {
            Vec::new()
        };
        let installed_skills = if matches!(
            scope,
            shell::quick_search::SearchScope::All
                | shell::quick_search::SearchScope::Skills
        ) {
            self.skills.read(cx).installed().to_vec()
        } else {
            Vec::new()
        };
        let i18n = self.i18n.clone();
        #[cfg(test)]
        let barrier = self.quick_search.async_search_barrier.clone();

        let task = cx.spawn(async move |weak, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    if let Some(hook) = barrier {
                        hook(&query, scope);
                    }
                    let sources = shell::quick_search::QuickSearchSources {
                        agent: &agent,
                        library_items: &library_items,
                        installed_skills: &installed_skills,
                        i18n: &i18n,
                    };
                    shell::quick_search::build_search_results(
                        &query, scope, &sources,
                    )
                })
                .await;
            let _ = weak.update(cx, |app, cx| {
                if app.active_dialog != state::ActiveDialog::QuickSearch
                    || app.service_epoch != service_epoch
                    || app.quick_search.request_seq != seq
                {
                    return;
                }
                let live_key = app.current_quick_search_key(cx);
                if live_key != key {
                    if !live_key.same_boundary(&key) {
                        if live_key.service_epoch != key.service_epoch
                            || live_key.agent_service_epoch
                                != key.agent_service_epoch
                        {
                            app.quick_search.clear_for_boundary();
                        } else {
                            app.quick_search.pending_key = None;
                            app.quick_search.pending_task = None;
                        }
                        app.schedule_quick_search_refresh(cx);
                        cx.notify();
                        return;
                    }
                    // Data revisions alone advanced while the search ran:
                    // commit these usable rows under the same hard boundary
                    // immediately (Enter/mouse see them), then coalesce a
                    // throttled refresh instead of starving the user.
                    let committed =
                        app.quick_search.commit_results(seq, key.clone(), rows);
                    app.schedule_quick_search_coalesced_refresh(cx);
                    if committed {
                        cx.notify();
                    }
                    return;
                }
                if app.quick_search.commit_results(seq, key, rows) {
                    cx.notify();
                }
            });
        });
        self.quick_search.pending_task = Some(task);
    }

    #[cfg(test)]
    pub(in crate::app) fn quick_search_results(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<shell::quick_search::QuickSearchRow> {
        let key = self.current_quick_search_key(cx);
        if self.quick_search.cached_key.as_ref() == Some(&key) {
            return self.quick_search.cached_rows.clone();
        }
        let studio = self.studio.read(cx);
        let library = self.library.read(cx);
        let skills = self.skills.read(cx);
        let sources = shell::quick_search::QuickSearchSources {
            agent: &studio.agent,
            library_items: library.items(),
            installed_skills: skills.installed(),
            i18n: &self.i18n,
        };
        shell::quick_search::build_search_results(
            &key.query,
            self.quick_search.scope,
            &sources,
        )
    }

    pub(in crate::app) fn render_quick_search_modal(
        &mut self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        self.schedule_quick_search_refresh(cx);
        let rows = &self.quick_search.cached_rows;
        let selected = if rows.is_empty() {
            0
        } else {
            self.quick_search.selected.min(rows.len() - 1)
        };
        self.quick_search.selected = selected;
        let weak = cx.entity().downgrade();
        let on_action: shell::quick_search::QuickSearchActionHandler =
            Rc::new(move |action, window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.handle_quick_search_action(action, window, cx);
                });
            });
        shell::quick_search::render_quick_search_layer(
            shell::quick_search::QuickSearchModalProps {
                query: self.quick_search.query.clone(),
                scope: self.quick_search.scope,
                selected,
                scroll: &self.quick_search.scroll,
                rows: &self.quick_search.cached_rows,
                theme: self.theme,
                ui: &self.ui,
                i18n: &self.i18n,
                on_action,
            },
            cx,
        )
    }

    /// Single production dispatch point for Quick Search modal actions
    /// (scope tabs, keyboard Confirm, and mouse/keyboard row Activate). The
    /// `Activate` branch shares [`Self::is_quick_search_cache_aligned`] with
    /// `confirm_quick_search`, so a rendered stale row can never bypass the
    /// hard-boundary fence even if it is clicked before the next redraw.
    pub(in crate::app) fn handle_quick_search_action(
        &mut self,
        action: shell::quick_search::QuickSearchAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            shell::quick_search::QuickSearchAction::SetScope(scope) => {
                self.set_quick_search_scope(scope, window, cx);
            }
            shell::quick_search::QuickSearchAction::Confirm => {
                self.confirm_quick_search(cx);
            }
            shell::quick_search::QuickSearchAction::Activate(target) => {
                if self.is_quick_search_cache_aligned(cx) {
                    self.activate_quick_search_target(target, cx);
                } else {
                    self.schedule_quick_search_refresh(cx);
                    cx.notify();
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "navigation_tests.rs"]
mod tests;
