//! Co-planar 44px shell top bars (dock + non-studio sections) and section navigation history.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use flowy_studio::{StudioPanel, StudioSurface};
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

    fn shell_nav_labels(&self) -> theme::ShellNavLabels {
        theme::ShellNavLabels {
            toggle_dock: self.t("titlebar.toggle_dock").into(),
            search: self.t("titlebar.search").into(),
            back: self.t("titlebar.back").into(),
            forward: self.t("titlebar.forward").into(),
        }
    }

    fn shell_nav_handler(
        cx: &Context<'_, Self>,
    ) -> impl Fn(theme::ShellNavCommand, &mut Window, &mut gpui::App) + Clone + 'static
    {
        let weak = cx.entity().downgrade();
        move |cmd, _window, cx| {
            let _ = weak.update(cx, |app, cx| {
                app.handle_shell_nav(cmd, cx);
            });
        }
    }

    fn render_shell_nav(&self, cx: &Context<'_, Self>) -> gpui::Div {
        theme::shell_nav_controls(
            self.shell_nav_state(cx),
            self.shell_nav_labels(),
            &self.theme,
            Self::shell_nav_handler(cx),
        )
    }

    fn render_caption_shell_nav(&self, cx: &Context<'_, Self>) -> gpui::Div {
        theme::shell_nav_caption_controls(
            self.shell_nav_state(cx),
            self.shell_nav_labels(),
            &self.theme,
            Self::shell_nav_handler(cx),
        )
    }

    pub(in crate::app) fn window_caption_bar(
        &self,
        cx: &Context<'_, Self>,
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

    pub(in crate::app) fn dock_top_bar(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let (leading, trailing) = theme::shell_nav_split_groups(
            self.shell_nav_state(cx),
            self.shell_nav_labels(),
            cfg!(target_os = "macos"),
            &self.theme,
            Self::shell_nav_handler(cx),
        );
        let bar = theme::TopBar::new("dock-top-bar")
            .surface(theme::TopBarSurface::Dock)
            .leading(leading)
            .trailing(trailing)
            .debug_selector("dock-top-bar");
        #[cfg(target_os = "macos")]
        let bar = bar
            .leading_inset(gpui::px(theme::MACOS_TRAFFIC_LIGHT_INSET))
            .draggable(true);
        bar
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
        let on_toggle_all: Arc<dyn Fn(&mut Window, &mut gpui::App) + 'static> =
            Arc::new(move |_window, cx| {
                let _ = weak_toggle.update(cx, |app, cx| {
                    app.tasks_drawer_show_all = !app.tasks_drawer_show_all;
                    if !app.tasks_drawer_show_all {
                        app.tasks_drawer_page_limit = 50;
                    }
                    cx.notify();
                });
            });
        let weak_more = cx.entity().downgrade();
        let on_load_more: Arc<dyn Fn(&mut Window, &mut gpui::App) + 'static> =
            Arc::new(move |_window, cx| {
                let _ = weak_more.update(cx, |app, cx| {
                    app.tasks_drawer_page_limit =
                        app.tasks_drawer_page_limit.saturating_add(50);
                    cx.notify();
                });
            });
        let weak_close = cx.entity().downgrade();
        let on_close: Arc<dyn Fn(bool, &mut Window, &mut gpui::App) + 'static> =
            Arc::new(move |focus_studio, _window, cx| {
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

    pub(in crate::app) fn toggle_tasks_section(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_dock_popovers();
        self.tasks_open = !self.tasks_open;
        cx.notify();
    }

    pub(super) fn dock_display_width(&self) -> f32 {
        self.dock_resize
            .map_or(self.prefs.dock_width, |drag| drag.current_width)
    }

    pub(super) fn begin_dock_resize(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        self.dock_resize = Some(flowy_ui::PanelResizeDrag::new(
            position,
            self.prefs.dock_width,
            flowy_ui::PanelResizeEdge::Trailing,
            flowy_ui::DOCK_MIN_WIDTH,
            flowy_ui::DOCK_MAX_WIDTH,
            flowy_ui::DOCK_WIDTH,
        ));
        cx.notify();
    }

    pub(super) fn update_dock_resize(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(drag) = self.dock_resize.as_mut() {
            drag.width_at(event.position);
            cx.notify();
        }
    }

    pub(super) fn finish_dock_resize(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(drag) = self.dock_resize.take() {
            self.prefs.dock_width =
                crate::prefs::clamp_dock_width(drag.current_width);
            self.prefs.save(self.store.root());
            cx.notify();
        }
    }

    pub(super) fn reset_dock_width(&mut self, cx: &mut Context<'_, Self>) {
        self.dock_resize = None;
        self.prefs.dock_width = flowy_ui::DOCK_WIDTH;
        self.prefs.save(self.store.root());
        cx.notify();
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

    pub(in crate::app) fn render_dock(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let user_name = self.auth.read(cx).session().map_or_else(
            || self.t("dock.user_fallback"),
            |session| session.display_name.clone(),
        );
        let top_bar = (!self.custom_caption_bar)
            .then(|| self.dock_top_bar(cx).into_any_element());
        let (
            studio_surface,
            active_work,
            board_blockers,
            board_active,
            chief_preview,
            snapshot,
        ) = {
            let studio = self.studio.read(cx);
            let read_snap = studio.read_snapshot();
            let chief_preview = read_snap.chief_preview().map(|text| {
                flowy_studio::sanitize_user_facing_summary(text, &|k| self.t(k))
            });
            let snapshot =
                shell::dock::DockSessionSnapshot::from_studio_read_snapshot(
                    read_snap,
                );
            (
                studio.surface,
                studio.total_active_work_count(),
                studio.board_blocker_count(),
                studio.board_active_count(),
                chief_preview,
                snapshot,
            )
        };
        let conv = self.conversation_actions.read(cx);
        let open_session_menu_id =
            conv.session_menu().map(|menu| menu.session_id.clone());
        let conversation_delete_busy = conv.is_delete_busy();
        let weak = cx.entity().downgrade();
        let on_action: shell::dock::DockActionHandler =
            Rc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |app, cx| {
                    app.handle_dock_action(action, cx);
                });
            });
        shell::dock::render_dock(
            shell::dock::DockProps {
                dock_width: self.dock_display_width(),
                top_bar,
                user_name,
                section: self.section,
                studio_surface,
                active_work,
                board_blockers,
                board_active,
                chief_preview,
                snapshot,
                tasks_open: self.tasks_open,
                open_session_menu_id: open_session_menu_id.as_deref(),
                conversation_delete_busy,
                user_menu_open: self.user_menu,
                notifications: &self.notifications,
                theme: self.theme,
                ui: &self.ui,
                i18n: &self.i18n,
                on_action,
                creation_enabled: self.studio.read(cx).agent.creation_enabled(),
            },
            window,
            cx,
        )
    }

    fn handle_dock_action(
        &mut self,
        action: shell::dock::DockAction,
        cx: &mut Context<'_, Self>,
    ) {
        use shell::dock::DockAction as A;
        match action {
            A::OpenChiefAssistant => {
                self.close_dock_popovers();
                self.updates.return_snapshot = None;
                self.push_section(Section::Studio, cx);
                self.studio.update(
                    cx,
                    flowy_studio::StudioPanel::open_chief_assistant,
                );
                cx.notify();
            }
            A::SelectNavigation { id, section } => {
                self.select_navigation(id, section, cx);
            }
            A::ToggleTasksSection => self.toggle_tasks_section(cx),
            A::OpenSession(session_id) => {
                self.close_dock_popovers();
                self.updates.return_snapshot = None;
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&session_id, cx);
                });
                cx.notify();
            }
            A::OpenSessionMenuAt {
                session_id,
                position,
            } => self.open_session_menu_at(&session_id, position, cx),
            A::ToggleSessionMenu(session_id) => {
                self.toggle_session_menu(&session_id, cx);
            }
            A::OpenAttentionTarget(target) => {
                self.close_dock_popovers();
                self.updates.return_snapshot = None;
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_attention_target(target, cx);
                });
                cx.notify();
            }
            A::ToggleUserMenu => self.toggle_user_menu(cx),
            A::ToggleNotificationPopover => {
                self.toggle_notification_popover(cx);
            }
            A::BeginResize(position) => self.begin_dock_resize(position, cx),
            A::ResetWidth => self.reset_dock_width(cx),
        }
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
        let rows = self.quick_search_results(cx);
        self.quick_search.move_selection(&rows, delta);
        cx.notify();
    }

    pub(in crate::app) fn confirm_quick_search(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let rows = self.quick_search_results(cx);
        if let Some(target) = self.quick_search.selected_target(&rows) {
            self.activate_quick_search_target(target, cx);
        }
    }

    fn activate_quick_search_target(
        &mut self,
        target: shell::quick_search::SearchTarget,
        cx: &mut Context<'_, Self>,
    ) {
        use shell::quick_search::SearchTarget as T;
        self.active_dialog = state::ActiveDialog::None;
        self.updates.return_snapshot = None;
        match target {
            T::Session(session_id) => {
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&session_id, cx);
                });
            }
            T::Artifact(artifact_id) => {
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
                self.push_section(Section::Studio, cx);
                let opened = self.studio.update(cx, |panel, cx| {
                    panel.open_work_in_main_stage(
                        &root_session_id,
                        &work_id,
                        title,
                        cx,
                    )
                });
                if !opened {
                    self.note("library.source.unavailable", cx);
                }
            }
            T::Message {
                session_id,
                root_session_id,
                work_id,
                anchor,
                fold_boundary_id,
                title,
            } => {
                let _ = (&root_session_id, &work_id, &title);
                self.push_section(Section::Studio, cx);
                let res = self.studio.update(cx, |panel, cx| {
                    panel.open_message_in_session(
                        &session_id,
                        anchor,
                        fold_boundary_id.as_deref(),
                        cx,
                    )
                });
                if let Err(err) = res {
                    self.note(err, cx);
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

    pub(in crate::app) fn quick_search_results(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<shell::quick_search::QuickSearchRow> {
        let query = self.quick_search.query.read(cx).value().trim().to_owned();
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
            &query,
            self.quick_search.scope,
            &sources,
        )
    }

    pub(in crate::app) fn render_quick_search_modal(
        &mut self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let rows = self.quick_search_results(cx);
        let selected = if rows.is_empty() {
            0
        } else {
            self.quick_search.selected.min(rows.len() - 1)
        };
        self.quick_search.selected = selected;
        let weak = cx.entity().downgrade();
        let on_action: shell::quick_search::QuickSearchActionHandler =
            Rc::new(move |action, window, cx| {
                let _ = weak.update(cx, |app, cx| match action {
                    shell::quick_search::QuickSearchAction::SetScope(scope) => {
                        app.set_quick_search_scope(scope, window, cx);
                    }
                    shell::quick_search::QuickSearchAction::Confirm => {
                        app.confirm_quick_search(cx);
                    }
                    shell::quick_search::QuickSearchAction::Activate(
                        target,
                    ) => {
                        app.activate_quick_search_target(target, cx);
                    }
                });
            });
        shell::quick_search::render_quick_search_layer(
            shell::quick_search::QuickSearchModalProps {
                query: self.quick_search.query.clone(),
                scope: self.quick_search.scope,
                selected,
                scroll: &self.quick_search.scroll,
                rows,
                theme: self.theme,
                ui: &self.ui,
                i18n: &self.i18n,
                on_action,
            },
            cx,
        )
    }
}

#[cfg(test)]
#[path = "navigation_tests.rs"]
mod tests;
