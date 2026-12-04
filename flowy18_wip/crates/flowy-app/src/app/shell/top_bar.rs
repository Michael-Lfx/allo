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
mod tests {
    use super::*;
    use crate::app::test_support::{open_sized_app, settle_frames, test_root};
    use crate::session::SessionStore;
    use gpui::{Modifiers, TestAppContext, point, px};
    use gpui_kit::test::TestQueryExt as _;

    #[test]
    fn push_section_decision_handles_noop_and_board_chat_reentry() {
        assert_eq!(
            decide_push_section(
                Section::Studio,
                Section::Studio,
                StudioSurface::Home,
            ),
            PushSectionAction::NoOp
        );
        assert_eq!(
            decide_push_section(
                Section::Studio,
                Section::Studio,
                StudioSurface::Chat,
            ),
            PushSectionAction::NoOp
        );
        assert_eq!(
            decide_push_section(
                Section::Board,
                Section::Board,
                StudioSurface::Board,
            ),
            PushSectionAction::NoOp
        );
        assert_eq!(
            decide_push_section(
                Section::Library,
                Section::Library,
                StudioSurface::Board,
            ),
            PushSectionAction::NoOp
        );
        assert_eq!(
            decide_push_section(
                Section::Board,
                Section::Board,
                StudioSurface::Chat,
            ),
            PushSectionAction::Transition {
                back_entry: Section::Studio,
            }
        );
        assert_eq!(
            decide_push_section(
                Section::Board,
                Section::Board,
                StudioSurface::Home,
            ),
            PushSectionAction::Transition {
                back_entry: Section::Studio,
            }
        );
        assert_eq!(
            decide_push_section(
                Section::Board,
                Section::Studio,
                StudioSurface::Chat,
            ),
            PushSectionAction::Transition {
                back_entry: Section::Board,
            }
        );
        assert_eq!(
            decide_push_section(
                Section::Board,
                Section::Library,
                StudioSurface::Chat,
            ),
            PushSectionAction::Transition {
                back_entry: Section::Studio,
            }
        );
        assert_eq!(
            decide_push_section(
                Section::Studio,
                Section::Board,
                StudioSurface::Chat,
            ),
            PushSectionAction::Transition {
                back_entry: Section::Studio,
            }
        );
    }

    #[gpui::test]
    fn board_chat_navigation_syncs_section_and_allows_reentry_and_back(
        cx: &mut TestAppContext,
    ) {
        let root = test_root("board-nav");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("history.json"),
            br#"{
                "active": "s-board-nav",
                "sessions": [
                    {
                        "id": "s-board-nav",
                        "title": "Board Jump Session",
                        "titled": true,
                        "updated_at": 1700000001000,
                        "status": { "kind": "idle" },
                        "messages": [
                            {
                                "id": "m-1",
                                "role": "user",
                                "content": [
                                    { "type": "text", "text": "Prepare Q4 summary" }
                                ],
                                "source": { "kind": "user" }
                            }
                        ],
                        "todos": []
                    }
                ]
            }"#,
        )
        .unwrap();

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = FlowyApp::new(
                SessionStore::new(root.clone()),
                false,
                window,
                cx,
            );
            app.screen = Screen::Main;
            app.ota.checked = true;
            app
        });
        cx.run_until_parked();

        // 1. Navigate to Board from Home.
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.select_navigation("board", Section::Board, cx);
                assert_eq!(app.section, Section::Board);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
                assert_eq!(app.nav_back, vec![Section::Studio]);
            });
        });

        // 2. Open a session from Board ("打开对话" flow). Observer /
        // SessionsChanged must sync `app.section` to `Studio` and push
        // `Board` onto `nav_back`.
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.studio.update(cx, |panel, cx| {
                    panel.open_session("s-board-nav", cx);
                });
            });
        });
        cx.run_until_parked();
        cx.read_entity(&app, |app, cx| {
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
            assert_eq!(app.section, Section::Studio);
            assert_eq!(app.nav_back, vec![Section::Studio, Section::Board]);
        });

        // 3. Click sidebar Progress Board again -> returns to Board and
        // pushes Studio onto nav_back.
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.select_navigation("board", Section::Board, cx);
                assert_eq!(app.section, Section::Board);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
                assert_eq!(
                    app.nav_back,
                    vec![Section::Studio, Section::Board, Section::Studio]
                );
            });
        });

        // 4. Back returns to Chat, then Back again returns to Board.
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.navigate_back(cx);
                assert_eq!(app.section, Section::Studio);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
                app.navigate_back(cx);
                assert_eq!(app.section, Section::Board);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
            });
        });

        // 5. Simulate desynced re-entry: `app.section == Section::Board` while
        // `studio.surface` moved to `Chat` before observer/event sync ran.
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.nav_back = vec![Section::Studio];
                app.nav_forward.clear();
                app.studio.update(cx, |panel, cx| {
                    panel.set_surface(StudioSurface::Chat, cx);
                });
                // Call immediately before GPUI flushes observers: `push_section`
                // must NOT no-op; it must push `Studio` and reopen Board.
                app.select_navigation("board", Section::Board, cx);
                assert_eq!(app.section, Section::Board);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
                assert_eq!(
                    app.nav_back,
                    vec![Section::Studio, Section::Studio]
                );
                app.navigate_back(cx);
                assert_eq!(app.section, Section::Studio);
                assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
            });
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn p1_1_more_section_credit_pill_mounts_root_credit_card_and_dismisses(
        cx: &TestAppContext,
    ) {
        let root = test_root("p1-1-more-credits");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            app.push_section(Section::More, cx);
        });
        settle_frames(&mut vcx);

        assert!(
            vcx.debug_bounds("studio-top-bar").is_none(),
            "StudioPanel must be unmounted on Section::More"
        );
        let custom_caption_bar =
            app.read_with(&vcx, |app, _| app.custom_caption_bar);
        let more_bar = vcx
            .debug_bounds("more-top-bar")
            .expect("more-top-bar must render on Section::More");
        assert!(
            (f32::from(more_bar.size.height) - theme::TOP_BAR_HEIGHT).abs()
                < 1.0,
            "more-top-bar must be 44px tall: {more_bar:?}"
        );
        if custom_caption_bar {
            assert!(
                vcx.debug_bounds("dock-top-bar").is_none(),
                "dock-top-bar must be omitted when custom caption bar hosts shell nav"
            );
            let caption = vcx
                .debug_bounds("window-caption-bar")
                .expect("window-caption-bar must render on Section::More");
            assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
            assert!(
                caption.bottom() <= more_bar.top() + px(0.5),
                "caption bar {caption:?} must sit above more-top-bar {more_bar:?}"
            );
        } else {
            let dock_bar = vcx
                .debug_bounds("dock-top-bar")
                .expect("dock-top-bar must render on Section::More");
            assert!(
                (f32::from(dock_bar.size.height) - theme::TOP_BAR_HEIGHT).abs()
                    < 1.0,
                "dock-top-bar must be 44px tall: {dock_bar:?}"
            );
            assert!(
                (dock_bar.top() - more_bar.top()).abs() <= px(0.5)
                    && (dock_bar.bottom() - more_bar.bottom()).abs() <= px(0.5),
                "dock-top-bar and more-top-bar must be co-planar: {dock_bar:?} vs {more_bar:?}"
            );
        }

        let trigger = app
            .read_with(&vcx, |app, cx| {
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("credit-pill-trigger")
            })
            .expect(
                "credit-pill-trigger anchor must be measured on Section::More",
            );
        assert!(vcx.debug_bounds("credit-card").is_none());

        // Click credit-pill-trigger -> root mounts credit-card even though StudioPanel is unmounted.
        vcx.simulate_click(trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let card = vcx
            .debug_bounds("credit-card")
            .expect("clicking credit-pill-trigger on Section::More must mount credit-card at window root");
        assert!(card.size.width > px(100.) && card.size.height > px(40.));

        // Clicking outside credit-card dismisses it cleanly via CloseRequested -> close_overlay.
        vcx.simulate_click(point(px(40.), px(260.)), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "clicking outside credit-card must dismiss it"
        );

        // Re-open, then opening a dock popover (prepare_dock_popover_toggle) must dismiss credit-card.
        vcx.simulate_click(trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("credit-card").is_some());
        app.update(&mut vcx, |app, cx| {
            app.toggle_user_menu(cx);
        });
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "prepare_dock_popover_toggle must dismiss credit-card"
        );

        // Close user menu, re-open credit-card, then verify OverlayHost -> StudioPanel::dismiss_overlay dismisses it cleanly.
        app.update(&mut vcx, |app, cx| {
            app.close_user_menu(cx);
        });
        settle_frames(&mut vcx);
        vcx.simulate_click(trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("credit-card").is_some());
        app.update(&mut vcx, |app, cx| {
            app.ui.overlays.update(cx, |_, cx| {
                cx.emit(theme::OverlayEvent::CloseRequested {
                    scope: "credit-card".into(),
                    reason: theme::CloseReason::Outside,
                });
            });
        });
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "OverlayEvent::CloseRequested(credit-card) must dismiss credit-card via StudioPanel::dismiss_overlay"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn p1_3_collapsed_dock_studio_controls_work_with_focus_cleared(
        cx: &TestAppContext,
    ) {
        let root = test_root("p1-3-collapsed-nav");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("history.json"),
            br#"{
                "active": "s-p1-3",
                "sessions": [
                    {
                        "id": "s-p1-3",
                        "title": "Collapsed Dock Chat",
                        "titled": true,
                        "updated_at": 1700000001000,
                        "status": { "kind": "idle" },
                        "messages": [
                            {
                                "id": "m-1",
                                "role": "user",
                                "content": [
                                    { "type": "text", "text": "Verify collapsed nav" }
                                ],
                                "source": { "kind": "user" }
                            }
                        ],
                        "todos": []
                    }
                ]
            }"#,
        )
        .unwrap();

        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (back_label, toggle_label) = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            app.push_section(Section::More, cx);
            app.push_section(Section::Studio, cx);
            app.studio.update(cx, |panel, cx| {
                panel.open_session("s-p1-3", cx);
            });
            app.toggle_dock(cx);
            (app.t("titlebar.back"), app.t("titlebar.toggle_dock"))
        });
        settle_frames(&mut vcx);

        app.read_with(&vcx, |app, cx| {
            assert!(!app.dock_visible);
            assert_eq!(app.section, Section::Studio);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
            assert_eq!(app.nav_back, vec![Section::Studio, Section::More]);
        });
        assert!(vcx.debug_bounds("dock-top-bar").is_none());
        assert!(vcx.debug_bounds("studio-top-bar").is_some());

        // Explicitly clear window focus before clicking titlebar-back.
        vcx.update(gpui::Window::blur);
        let back_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(&back_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("visible titlebar-back button")
                .bounds()
        });
        vcx.simulate_click(back_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);

        app.read_with(&vcx, |app, _| {
            assert_eq!(
                app.section,
                Section::More,
                "clicking titlebar-back without focus must pop nav_back"
            );
            assert_eq!(app.nav_back, vec![Section::Studio]);
            assert!(!app.dock_visible);
        });

        // Return to Studio Chat (still collapsed), clear focus again, and click titlebar-toggle-dock.
        app.update(&mut vcx, |app, cx| {
            app.navigate_forward(cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert_eq!(app.section, Section::Studio);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
            assert!(!app.dock_visible);
        });
        vcx.update(gpui::Window::blur);
        let toggle_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(&toggle_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("visible titlebar-toggle-dock button")
                .bounds()
        });
        vcx.simulate_click(toggle_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);

        let (custom_caption_bar, dock_visible) = app
            .read_with(&vcx, |app, _| {
                (app.custom_caption_bar, app.dock_visible)
            });
        assert!(
            dock_visible,
            "clicking titlebar-toggle-dock without focus must re-open dock"
        );
        if custom_caption_bar {
            assert!(
                vcx.debug_bounds("dock-top-bar").is_none(),
                "dock-top-bar stays omitted when custom caption bar hosts nav"
            );
        } else {
            assert!(
                vcx.debug_bounds("dock-top-bar").is_some(),
                "dock-top-bar must reappear once dock re-opens"
            );
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn login_screen_omits_dock_and_studio_top_bars(cx: &TestAppContext) {
        let root = test_root("login-no-topbars");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        settle_frames(&mut vcx);

        let nav_labels = app.read_with(&vcx, |app, _| {
            assert_eq!(app.screen, Screen::Login);
            [
                app.t("titlebar.toggle_dock"),
                app.t("titlebar.search"),
                app.t("titlebar.back"),
                app.t("titlebar.forward"),
            ]
        });
        assert!(
            vcx.debug_bounds("dock-top-bar").is_none(),
            "Screen::Login must not render dock-top-bar"
        );
        assert!(
            vcx.debug_bounds("studio-top-bar").is_none(),
            "Screen::Login must not render studio-top-bar"
        );
        assert!(
            vcx.debug_bounds("more-top-bar").is_none(),
            "Screen::Login must not render more-top-bar"
        );
        for label in &nav_labels {
            let has_visible = vcx.update(|window, _| {
                window
                    .find_all_by_label(label)
                    .iter()
                    .any(gpui_kit::test::ElementSnapshot::visible)
            });
            assert!(
                !has_visible,
                "Screen::Login must not render shell toolbar control {label:?}"
            );
        }
        #[cfg(target_os = "windows")]
        {
            let caption = vcx.debug_bounds("window-caption-bar").expect(
                "Screen::Login on Windows must render 36px window-caption-bar",
            );
            assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn dock_top_bar_nav_is_symmetrical_at_248px_and_sits_below_caption_bar(
        cx: &TestAppContext,
    ) {
        let root = test_root("dock-nav-symmetry");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (toggle_label, search_label, back_label, forward_label) = app
            .update(&mut vcx, |app, _| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                app.dock_visible = true;
                (
                    app.t("titlebar.toggle_dock"),
                    app.t("titlebar.search"),
                    app.t("titlebar.back"),
                    app.t("titlebar.forward"),
                )
            });
        settle_frames(&mut vcx);

        let custom_caption_bar =
            app.read_with(&vcx, |app, _| app.custom_caption_bar);
        let (toggle, search, back, forward) = vcx.update(|window, _| {
            let find = |label: &str| {
                let matches: Vec<_> = window
                    .find_all_by_label(label)
                    .into_iter()
                    .filter(|n| {
                        n.visible() && n.role() == Some(gpui::Role::Button)
                    })
                    .collect();
                assert_eq!(
                    matches.len(),
                    1,
                    "expected exactly one visible button for {label}, found {}",
                    matches.len()
                );
                matches[0].bounds()
            };
            (
                find(&toggle_label),
                find(&search_label),
                find(&back_label),
                find(&forward_label),
            )
        });

        if custom_caption_bar {
            assert!(
                vcx.debug_bounds("dock-top-bar").is_none(),
                "dock-top-bar must be omitted when custom caption bar hosts nav"
            );
            for removed_menu in [
                "caption-menu-file",
                "caption-menu-edit",
                "caption-menu-view",
            ] {
                assert!(
                    vcx.debug_bounds(removed_menu).is_none(),
                    "{removed_menu} must be removed from custom caption bar"
                );
            }
            let caption = vcx
                .debug_bounds("window-caption-bar")
                .expect("window-caption-bar must render on Screen::Main");
            assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
            for (name, btn) in [
                ("toggle", toggle),
                ("search", search),
                ("back", back),
                ("forward", forward),
            ] {
                assert!(
                    btn.top() >= caption.top() - px(0.5)
                        && btn.bottom() <= caption.bottom() + px(0.5),
                    "{name} {btn:?} must sit inside caption bar {caption:?}"
                );
            }
            assert!(
                toggle.left() - caption.left() <= px(16.0),
                "titlebar-toggle-dock {toggle:?} must start near left edge of caption bar {caption:?}"
            );
            assert!(
                toggle.right() <= search.left()
                    && search.right() < back.left()
                    && back.right() <= forward.left(),
                "nav controls must stay ordered left-to-right: toggle={toggle:?}, search={search:?}, back={back:?}, forward={forward:?}"
            );

            // Clicking titlebar-search inside window-caption-bar opens Quick Search.
            vcx.simulate_click(search.center(), Modifiers::none());
            settle_frames(&mut vcx);
            app.read_with(&vcx, |app, _| {
                assert_eq!(
                    app.active_dialog,
                    crate::app::state::ActiveDialog::QuickSearch,
                    "clicking titlebar-search in window-caption-bar must open QuickSearch"
                );
            });
            app.update(&mut vcx, |app, cx| {
                app.active_dialog = crate::app::state::ActiveDialog::None;
                cx.notify();
            });
            settle_frames(&mut vcx);

            // Collapsing dock must not create duplicate shell nav controls across
            // Studio, Automation, or More top bars.
            app.update(&mut vcx, |app, cx| {
                app.toggle_dock(cx);
            });
            for (name, section) in [
                ("Studio", Section::Studio),
                ("Automation", Section::Automation),
                ("More", Section::More),
            ] {
                app.update(&mut vcx, |app, cx| {
                    app.push_section(section, cx);
                });
                settle_frames(&mut vcx);
                let visible_toggle_count = vcx.update(|window, _| {
                    window
                        .find_all_by_label(&toggle_label)
                        .into_iter()
                        .filter(|n| {
                            n.visible() && n.role() == Some(gpui::Role::Button)
                        })
                        .count()
                });
                assert_eq!(
                    visible_toggle_count, 1,
                    "collapsing dock on {name} (Windows/Linux CSD) must keep exactly one toggle button in caption bar"
                );
            }
        } else {
            let dock_bar = vcx
                .debug_bounds("dock-top-bar")
                .expect("dock-top-bar must render on Screen::Main");
            assert!(
                dock_bar.right() - forward.right() <= px(16.0),
                "titlebar-forward {forward:?} must sit flush near right edge of dock-top-bar {dock_bar:?}"
            );
            #[cfg(not(target_os = "macos"))]
            assert!(
                toggle.left() - dock_bar.left() <= px(16.0),
                "titlebar-toggle-dock {toggle:?} must sit flush near left edge of dock-top-bar {dock_bar:?}"
            );
            #[cfg(target_os = "macos")]
            assert!(
                toggle.left() - dock_bar.left() >= px(75.5),
                "titlebar-toggle-dock {toggle:?} must clear macOS 76px inset on {dock_bar:?}"
            );
            assert!(
                back.left() - search.right() >= px(40.0),
                "left nav {search:?} and right nav {back:?} must split symmetrically across 248px dock"
            );
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn all_main_sections_converge_onto_44px_top_bar_and_reach_credit_pill(
        cx: &TestAppContext,
    ) {
        let root = test_root("all-sections-top-bar");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("history.json"),
            br#"{
                "active": "s-topbar-all",
                "sessions": [
                    {
                        "id": "s-topbar-all",
                        "title": "TopBar Convergence Session",
                        "titled": true,
                        "updated_at": 1700000001000,
                        "status": { "kind": "idle" },
                        "messages": [
                            {
                                "id": "m-1",
                                "role": "user",
                                "content": [
                                    { "type": "text", "text": "Check 44px top bar" }
                                ],
                                "source": { "kind": "user" }
                            }
                        ],
                        "todos": []
                    }
                ]
            }"#,
        )
        .unwrap();

        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (mine_label, create_label, explore_label, new_skill_label) = app
            .update(&mut vcx, |app, _| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                (
                    app.t("skills.mine"),
                    app.t("skills.create"),
                    app.t("skills.library_explore"),
                    app.t("skills.new_skill"),
                )
            });

        let sections: [(&str, Section, Option<StudioSurface>, &'static str);
            8] = [
            (
                "Home",
                Section::Studio,
                Some(StudioSurface::Home),
                "studio-top-bar",
            ),
            (
                "Chat",
                Section::Studio,
                Some(StudioSurface::Chat),
                "studio-top-bar",
            ),
            (
                "Board",
                Section::Board,
                Some(StudioSurface::Board),
                "studio-top-bar",
            ),
            (
                "Automation",
                Section::Automation,
                Some(StudioSurface::Automation),
                "automation-top-bar",
            ),
            ("Library", Section::Library, None, "library-top-bar"),
            ("Skills", Section::Skills, None, "skills-top-bar"),
            ("MySkills", Section::MySkills, None, "my-skills-top-bar"),
            ("More", Section::More, None, "more-top-bar"),
        ];

        for (width, height) in [(1280., 820.), (900., 640.)] {
            vcx.simulate_resize(gpui::size(px(width), px(height)));
            settle_frames(&mut vcx);

            for (name, section, studio_surface, bar_selector) in sections {
                app.update(&mut vcx, |app, cx| {
                    app.push_section(section, cx);
                    if let Some(surface) = studio_surface {
                        app.studio.update(cx, |panel, cx| {
                            if surface == StudioSurface::Chat {
                                panel.open_session("s-topbar-all", cx);
                            } else {
                                panel.set_surface(surface, cx);
                            }
                        });
                    }
                });
                settle_frames(&mut vcx);

                let custom_caption_bar =
                    app.read_with(&vcx, |app, _| app.custom_caption_bar);
                let section_bar =
                    vcx.debug_bounds(bar_selector).unwrap_or_else(|| {
                        panic!(
                            "{width}x{height} {name}: missing {bar_selector}"
                        )
                    });
                assert!(
                    (f32::from(section_bar.size.height)
                        - theme::TOP_BAR_HEIGHT)
                        .abs()
                        < 1.0,
                    "{width}x{height} {name}: {bar_selector} not 44px: {section_bar:?}"
                );
                if custom_caption_bar {
                    assert!(
                        vcx.debug_bounds("dock-top-bar").is_none(),
                        "{width}x{height} {name}: dock-top-bar must be omitted when custom caption bar hosts nav"
                    );
                    let caption = vcx
                        .debug_bounds("window-caption-bar")
                        .unwrap_or_else(|| {
                            panic!("{width}x{height} {name}: missing window-caption-bar")
                        });
                    assert_eq!(
                        caption.size.height,
                        px(theme::WINDOW_CAPTION_HEIGHT)
                    );
                    assert!(
                        caption.bottom() <= section_bar.top() + px(0.5),
                        "{width}x{height} {name}: caption bar {caption:?} must sit above {bar_selector} {section_bar:?}"
                    );
                } else {
                    let dock_bar =
                        vcx.debug_bounds("dock-top-bar").unwrap_or_else(|| {
                            panic!(
                                "{width}x{height} {name}: missing dock-top-bar"
                            )
                        });
                    assert!(
                        (f32::from(dock_bar.size.height)
                            - theme::TOP_BAR_HEIGHT)
                            .abs()
                            < 1.0,
                        "{width}x{height} {name}: dock-top-bar not 44px: {dock_bar:?}"
                    );
                    assert!(
                        (dock_bar.top() - section_bar.top()).abs() <= px(0.5)
                            && (dock_bar.bottom() - section_bar.bottom()).abs()
                                <= px(0.5),
                        "{width}x{height} {name}: {bar_selector} not co-planar with dock-top-bar: {dock_bar:?} vs {section_bar:?}"
                    );
                }

                let credit_trigger = app
                    .read_with(&vcx, |app, cx| {
                        app.ui
                            .overlays
                            .read(cx)
                            .anchor_bounds("credit-pill-trigger")
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "{width}x{height} {name}: missing credit-pill-trigger"
                        )
                    });
                assert!(
                    credit_trigger.top() >= section_bar.top() - px(0.5)
                        && credit_trigger.bottom()
                            <= section_bar.bottom() + px(0.5)
                        && credit_trigger.right()
                            <= section_bar.right() + px(0.5),
                    "{width}x{height} {name}: credit-pill-trigger {credit_trigger:?} outside {section_bar:?}"
                );

                if section == Section::Library {
                    for id in [
                        "library-sort",
                        "library-view-grid",
                        "library-view-list",
                    ] {
                        let bounds =
                            vcx.debug_bounds(id).unwrap_or_else(|| {
                                panic!("{width}x{height} Library: missing {id}")
                            });
                        assert!(
                            bounds.top() >= section_bar.top() - px(0.5)
                                && bounds.bottom()
                                    <= section_bar.bottom() + px(0.5)
                                && bounds.right()
                                    <= section_bar.right() + px(0.5),
                            "{width}x{height} Library: {id} {bounds:?} clipped outside 44px {section_bar:?}"
                        );
                    }
                    let search = vcx
                        .debug_bounds("library-search")
                        .expect("library-search bounds");
                    assert!(
                        search.top() >= section_bar.bottom(),
                        "{width}x{height} Library: library-search {search:?} must sit below {section_bar:?}"
                    );
                }

                if section == Section::Skills {
                    for label in [&mine_label, &create_label] {
                        let btn = vcx.update(|window, _| {
                            window
                                .find_all_by_label(label)
                                .into_iter()
                                .find(|n| {
                                    n.visible()
                                        && n.role()
                                            == Some(gpui::Role::Button)
                                })
                                .unwrap_or_else(|| {
                                    panic!("{width}x{height} Skills: missing button {label}")
                                })
                                .bounds()
                        });
                        assert!(
                            btn.top() >= section_bar.top() - px(0.5)
                                && btn.bottom()
                                    <= section_bar.bottom() + px(0.5)
                                && btn.right() <= section_bar.right() + px(0.5),
                            "{width}x{height} Skills: {label} {btn:?} clipped outside 44px {section_bar:?}"
                        );
                    }
                    let search = vcx
                        .debug_bounds("skills-search")
                        .expect("skills-search bounds");
                    assert!(
                        search.top() >= section_bar.bottom(),
                        "{width}x{height} Skills: skills-search {search:?} must sit below {section_bar:?}"
                    );
                }

                if section == Section::MySkills {
                    let explore_btn = vcx.update(|window, _| {
                        window
                            .find_all_by_label(&explore_label)
                            .into_iter()
                            .find(|n| {
                                n.visible()
                                    && n.role() == Some(gpui::Role::Button)
                            })
                            .expect("my-skills-explore visible")
                            .bounds()
                    });
                    assert!(
                        explore_btn.top() >= section_bar.top() - px(0.5)
                            && explore_btn.bottom()
                                <= section_bar.bottom() + px(0.5)
                            && explore_btn.right()
                                <= section_bar.right() + px(0.5),
                        "{width}x{height} MySkills: explore {explore_btn:?} clipped outside 44px {section_bar:?}"
                    );
                    let search = vcx
                        .debug_bounds("my-skills-search")
                        .expect("my-skills-search bounds");
                    assert!(
                        search.top() >= section_bar.bottom(),
                        "{width}x{height} MySkills: my-skills-search {search:?} must sit below {section_bar:?}"
                    );
                }
            }
        }

        // Verify credit-pill-trigger mounts root `credit-card` on both `Library`
        // and `Skills`, and hosted Library/Skills top-bar popovers still open.
        for section in [Section::Library, Section::Skills] {
            app.update(&mut vcx, |app, cx| {
                app.push_section(section, cx);
            });
            settle_frames(&mut vcx);

            let trigger = app
                .read_with(&vcx, |app, cx| {
                    app.ui
                        .overlays
                        .read(cx)
                        .anchor_bounds("credit-pill-trigger")
                })
                .expect("credit-pill-trigger measured");
            vcx.simulate_click(trigger.center(), Modifiers::none());
            settle_frames(&mut vcx);
            assert!(
                vcx.debug_bounds("credit-card").is_some(),
                "{section:?}: clicking credit-pill-trigger must mount credit-card"
            );
            vcx.simulate_click(point(px(40.), px(260.)), Modifiers::none());
            settle_frames(&mut vcx);
            assert!(
                vcx.debug_bounds("credit-card").is_none(),
                "{section:?}: clicking outside must dismiss credit-card"
            );
        }

        // Hosted Library sort menu opens from `library-top-bar` and closes cleanly.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::Library, cx);
        });
        settle_frames(&mut vcx);
        let sort_bounds = vcx
            .debug_bounds("library-sort")
            .expect("library-sort in library-top-bar");
        vcx.simulate_click(sort_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("library-sort-newest").is_some(),
            "clicking library-sort in host top bar must open sort popover"
        );
        app.update(&mut vcx, |app, cx| {
            app.library
                .update(cx, flowy_studio::library::LibraryPanel::close_popup);
        });
        settle_frames(&mut vcx);

        // Skills create menu opens from `skills-top-bar`.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::Skills, cx);
        });
        settle_frames(&mut vcx);
        let create_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(&create_label)
                .into_iter()
                .find(|n| n.visible() && n.role() == Some(gpui::Role::Button))
                .expect("skills-create visible")
                .bounds()
        });
        vcx.simulate_click(create_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let has_create_menu_item = vcx.update(|window, _| {
            window
                .find_all_by_label(&new_skill_label)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible)
        });
        assert!(
            has_create_menu_item,
            "clicking skills-create in skills-top-bar must open create menu"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn popover_mutual_exclusion_library_skills_credits_and_section_switch(
        cx: &TestAppContext,
    ) {
        let root = test_root("popover-mutual-exclusion");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let create_label = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            app.push_section(Section::Library, cx);
            app.t("skills.create")
        });
        settle_frames(&mut vcx);

        // 1. On Library, open library-sort-menu and hover credit-pill:
        //    hover MUST NOT open Credits while library-sort-menu owns active_scope.
        let sort_bounds = vcx
            .debug_bounds("library-sort")
            .expect("library-sort in library-top-bar");
        vcx.simulate_click(sort_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("library-sort-newest").is_some());

        let credit_trigger = app
            .read_with(&vcx, |app, cx| {
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("credit-pill-trigger")
            })
            .expect("credit-pill-trigger anchor on Library");
        vcx.simulate_mouse_move(
            credit_trigger.center(),
            None,
            Modifiers::none(),
        );
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "hovering credit-pill while library-sort-menu is open must not mount credit-card"
        );
        assert!(
            app.read_with(&vcx, |app, cx| {
                !app.studio.read(cx).has_global_status_popover()
            }),
            "hovering credit-pill while library-sort-menu is open must not arm Credits"
        );

        // Move cursor off credit-pill before switching sections so hover does
        // not auto-open Credits on Skills before the explicit click below.
        vcx.simulate_mouse_move(
            point(px(40.), px(260.)),
            None,
            Modifiers::none(),
        );
        settle_frames(&mut vcx);

        // 2. Switching section clears library-sort-menu cleanly.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::Skills, cx);
        });
        settle_frames(&mut vcx);
        assert!(
            app.read_with(&vcx, |app, cx| {
                app.library.read(cx).popup_scope().is_none()
            }),
            "apply_section must clear stale Library popup"
        );

        // 3. On Skills, open credit-card, then open skills-create-menu -> credit-card closes;
        //    hovering credit-pill while skills-create-menu is open must NOT leave zombie Credits.
        let skills_credit = app
            .read_with(&vcx, |app, cx| {
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("credit-pill-trigger")
            })
            .expect("credit-pill-trigger anchor on Skills");
        vcx.simulate_click(skills_credit.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("credit-card").is_some());

        let create_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(&create_label)
                .into_iter()
                .find(|n| n.visible() && n.role() == Some(gpui::Role::Button))
                .expect("skills-create visible")
                .bounds()
        });
        vcx.simulate_click(create_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "clicking skills-create while credit-card is open must dismiss credit-card"
        );
        vcx.simulate_click(create_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(app.read_with(&vcx, |app, _| app.skills.create_menu));

        vcx.simulate_mouse_move(
            skills_credit.center(),
            None,
            Modifiers::none(),
        );
        settle_frames(&mut vcx);
        assert!(
            app.read_with(&vcx, |app, cx| {
                !app.studio.read(cx).has_global_status_popover()
            }),
            "hovering credit-pill while skills-create-menu is open must not arm zombie Credits"
        );
        vcx.simulate_mouse_move(
            point(px(40.), px(260.)),
            None,
            Modifiers::none(),
        );
        settle_frames(&mut vcx);

        // 4. Closing skills-create-menu via section switch clears skills.create_menu and stale popovers.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::More, cx);
        });
        settle_frames(&mut vcx);
        assert!(
            !app.read_with(&vcx, |app, _| app.skills.create_menu),
            "apply_section must clear skills.create_menu"
        );
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "no zombie credit-card may appear after closing skills-create-menu"
        );

        // 5. Open credit-card on More, then switch to Board -> must clear studio popover.
        let more_credit = app
            .read_with(&vcx, |app, cx| {
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("credit-pill-trigger")
            })
            .expect("credit-pill-trigger anchor on More");
        vcx.simulate_click(more_credit.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(vcx.debug_bounds("credit-card").is_some());
        vcx.simulate_mouse_move(
            point(px(40.), px(260.)),
            None,
            Modifiers::none(),
        );
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::Board, cx);
            assert!(
                !app.studio.read(cx).has_global_status_popover(),
                "apply_section(Board) must clear stale global status popover immediately"
            );
        });
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("credit-card").is_none(),
            "apply_section(Board) must clear stale global status popover"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn top_bar_controls_respect_32px_ceiling_at_comfortable_16px_font(
        cx: &TestAppContext,
    ) {
        let root = test_root("topbar-32px-ceiling");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (mine_label, create_label, explore_label) =
            vcx.update(|window, cx| {
                app.update(cx, |app, cx| {
                    app.screen = Screen::Main;
                    app.ota.checked = true;
                    app.prefs.density = crate::prefs::Density::Comfortable;
                    app.prefs.font_size = 16;
                    app.apply_appearance(window, cx);
                    app.push_section(Section::Skills, cx);
                    (
                        app.t("skills.mine"),
                        app.t("skills.create"),
                        app.t("skills.library_explore"),
                    )
                })
            });
        settle_frames(&mut vcx);

        let find_button_height = |vcx: &mut gpui::VisualTestContext,
                                  label: &str|
         -> f32 {
            vcx.update(|window, _| {
                f32::from(
                    window
                        .find_all_by_label(label)
                        .into_iter()
                        .find(|n| {
                            n.visible() && n.role() == Some(gpui::Role::Button)
                        })
                        .unwrap_or_else(|| panic!("missing button {label:?}"))
                        .bounds()
                        .size
                        .height,
                )
            })
        };

        let mine_h = find_button_height(&mut vcx, &mine_label);
        let create_h = find_button_height(&mut vcx, &create_label);
        assert!(
            mine_h <= 32.5,
            "skills-mine must stay <= 32px at Comfortable/16px, got {mine_h}"
        );
        assert!(
            create_h <= 32.5,
            "skills-create must stay <= 32px at Comfortable/16px, got {create_h}"
        );

        // MySkills explore button must also respect <= 32px ceiling.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::MySkills, cx);
        });
        settle_frames(&mut vcx);
        let explore_h = find_button_height(&mut vcx, &explore_label);
        assert!(
            explore_h <= 32.5,
            "my-skills-explore must stay <= 32px at Comfortable/16px, got {explore_h}"
        );

        // Library sort button & icon_segment_group must stay aligned and <= 32px.
        app.update(&mut vcx, |app, cx| {
            app.push_section(Section::Library, cx);
        });
        settle_frames(&mut vcx);
        let sort_h = f32::from(
            vcx.debug_bounds("library-sort")
                .expect("library-sort bounds")
                .size
                .height,
        );
        let grid_h = f32::from(
            vcx.debug_bounds("library-view-grid")
                .expect("library-view-grid bounds")
                .size
                .height,
        );
        assert!(
            sort_h <= 32.5 && grid_h <= 32.5,
            "library top-bar controls must stay <= 32px: sort={sort_h}, grid={grid_h}"
        );
        assert!(
            (sort_h - grid_h).abs() <= 6.0,
            "library sort and segment height should stay aligned: sort={sort_h}, grid={grid_h}"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
