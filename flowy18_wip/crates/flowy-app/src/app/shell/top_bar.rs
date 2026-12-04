//! Co-planar 44px shell top bars (dock + non-studio sections) and section navigation history.

use crate::app::{FlowyApp, Screen, Section, bootstrap};
use flowy_studio::StudioSurface;
use flowy_ui as theme;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*};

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
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let is_login = self.screen == Screen::Login;
        let bar = theme::WindowCaptionBar::new(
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
        });
        let bar = if self.screen == Screen::Main {
            bar.leading(self.render_caption_shell_nav(cx))
        } else {
            bar
        };
        bar.render(window, cx, &self.theme)
            .debug_selector(|| "window-caption-bar".to_owned())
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
            .trailing(trailing);
        #[cfg(target_os = "macos")]
        let bar = bar
            .leading_inset(gpui::px(theme::MACOS_TRAFFIC_LIGHT_INSET))
            .draggable(true);
        bar.render(&self.theme)
            .debug_selector(|| "dock-top-bar".to_owned())
    }

    pub(in crate::app) fn section_top_bar(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        center_trailing: Option<AnyElement>,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let title = title.into();
        let triggers = self
            .studio
            .update(cx, |panel, cx| panel.render_global_status_triggers(cx));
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

        let mut bar = theme::TopBar::new(id)
            .surface(theme::TopBarSurface::Canvas)
            .center(center)
            .trailing(triggers);
        if !self.dock_visible && !self.custom_caption_bar {
            bar = bar.leading(self.render_shell_nav(cx));
        }
        #[cfg(target_os = "macos")]
        {
            bar = bar
                .leading_inset(if !self.dock_visible {
                    gpui::px(theme::MACOS_TRAFFIC_LIGHT_INSET)
                } else {
                    gpui::px(0.)
                })
                .draggable(true);
        }
        bar.render(&self.theme)
            .debug_selector(move || id.to_owned())
    }

    pub(in crate::app) fn toggle_dock(&mut self, cx: &mut Context<'_, Self>) {
        if self.screen != Screen::Main {
            return;
        }
        self.close_dock_popovers();
        self.dock_visible = !self.dock_visible;
        let nav = self.shell_nav_state(cx);
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            panel.sync_shell_nav(nav, cx);
        });
        cx.notify();
    }

    pub(in crate::app) fn open_search(&mut self, cx: &mut Context<'_, Self>) {
        if self.screen != Screen::Main {
            return;
        }
        self.open_quick_search(cx);
    }

    pub(in crate::app) fn navigate_back(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_section_from_studio(cx);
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

    pub(in crate::app) fn apply_section(
        &mut self,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        self.section = section;
        self.dismiss_transient_popovers(cx);
        if section == Section::Studio {
            self.notice = None;
        }
        self.sync_studio_surface(cx);
        self.sync_studio_shell_nav(cx);
        cx.notify();
        if section == Section::Skills {
            self.refresh_skills(cx);
        }
    }
}

#[cfg(test)]
#[path = "top_bar_tests.rs"]
mod tests;
