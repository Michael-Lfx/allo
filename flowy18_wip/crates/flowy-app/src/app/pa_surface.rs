//! The app owns the account connection. Navigation only changes which view
//! is mounted, so hiding the conversation does not stop its work.

use super::Screen;
use flowy_pa_client::{Client, window::PaWindow};
use gpui::{Entity, Subscription, Task};

#[derive(Default)]
pub(super) struct PaSurface {
    pub(super) owner: Option<i64>,
    pub(super) route: Option<flowy_agent::TierSpec>,
    pub(super) gateway: Option<flowy_pa_client::gateway::Gateway>,
    pub(super) catalog_received: bool,
    pub(super) draft: Option<String>,
    pub(super) connection: Connection,
}

#[derive(Default)]
pub(super) enum Connection {
    #[default]
    Idle,
    Connecting {
        _job: Task<()>,
    },
    Ready(Client),
    Mounted {
        view: Entity<PaWindow>,
        _closed: Subscription,
    },
    Failed(&'static str),
}

impl PaSurface {
    pub(super) fn window(&self) -> Option<Entity<PaWindow>> {
        match &self.connection {
            Connection::Mounted { view, .. } => Some(view.clone()),
            _ => None,
        }
    }

    pub(super) fn offer_starter(
        &mut self,
        screen: Screen,
        text: &str,
        cx: &mut gpui::App,
    ) {
        if self.draft.is_none()
            && self.window().is_none_or(|v| v.read(cx).prompt_is_empty(cx))
        {
            self.queue_draft(screen, text, cx);
        }
    }

    #[cfg(test)]
    pub(super) fn pending_draft(&self) -> Option<&str> {
        self.draft.as_deref()
    }

    pub(super) fn queue_draft(
        &mut self,
        screen: Screen,
        text: &str,
        cx: &mut gpui::App,
    ) {
        if screen != Screen::Main {
            return;
        }
        if let Some(view) = self.window() {
            view.update(cx, |view, cx| view.fill_prompt(text, cx));
        } else {
            self.draft = Some(text.to_owned());
        }
    }

    pub(super) fn disconnect(&mut self, cx: &mut gpui::App) {
        if let Some(view) = self.window() {
            view.update(cx, PaWindow::disconnect);
        }
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        Section,
        test_support::{open_sized_app, settle_frames, test_root},
    };

    #[gpui::test]
    fn unverified_profile_never_binds_or_hands_a_draft_to_the_next_account(
        cx: &gpui::TestAppContext,
    ) {
        let root = test_root("pa-pending");
        let (app, mut window) = open_sized_app(cx, &root, 1024., 768.);
        app.update(&mut window, |app, cx| {
            app.pa.queue_draft(app.screen, "signed out", cx);
            assert!(app.pa.draft.is_none());
            app.screen = Screen::Main;
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(crate::session::Session {
                    access_token: String::new(),
                    email: String::new(),
                    display_name: String::new(),
                    user_id: None,
                }));
            });
            assert!(!app.inspecting_work);
            app.pa.queue_draft(app.screen, "draft one", cx);
        });
        settle_frames(&mut window);
        app.update(&mut window, |app, cx| {
            assert!(matches!(app.pa.connection, Connection::Idle));
            assert!(app.pa.window().is_none());
            assert!(!flowy_core::fs::exists(root.join("pa")).unwrap());
            app.section = Section::Board;
            cx.notify();
        });
        settle_frames(&mut window);
        app.update(&mut window, |app, cx| {
            assert_eq!(app.pa.draft.as_deref(), Some("draft one"));
            app.reset_for_service_boundary(false, cx);
            assert!(app.pa.draft.is_none());
            assert!(!app.inspecting_work);
            app.pa.queue_draft(app.screen, "draft two", cx);
            app.sign_out(cx);
            assert!(app.pa.draft.is_none());
            assert!(app.pa.window().is_none());
            assert_eq!(app.screen, Screen::Login);
        });
    }

    #[gpui::test]
    fn cloud_switch_and_downgrade_recheck_the_selected_tier(
        cx: &gpui::TestAppContext,
    ) {
        let root = test_root("pa-cloud-tiers");
        let (app, mut win) = open_sized_app(cx, &root, 1024., 768.);
        app.update(&mut win, |app, cx| {
            app.prefs.model = flowy_agent::Model::Lite;
            app.pa.route = flowy_agent::CLOUD_TIERS
                .iter()
                .find(|tier| tier.tier == app.prefs.model)
                .copied();
            app.pa.catalog_received = true;
            assert!(app.pa_route_enabled(cx));
            app.prefs.model = flowy_agent::Model::Max;
            app.cloud_sync.update(cx, |rt, _| rt.set_effective_tier(1));
            assert!(app.pa_route_enabled(cx));
            app.pa.route = flowy_agent::CLOUD_TIERS
                .iter()
                .find(|tier| tier.tier == app.prefs.model)
                .copied();
            app.cloud_sync.update(cx, |rt, _| rt.set_effective_tier(0));
            assert!(!app.pa_route_enabled(cx));
            app.prefs.model = flowy_agent::Model::Lite;
            assert!(app.pa_route_enabled(cx));
        });
    }

    #[gpui::test]
    fn ordinary_chat_owns_both_documents_across_navigation(
        cx: &gpui::TestAppContext,
    ) {
        use gpui_kit::test::TestQueryExt;
        use std::time::{Duration, Instant};
        fn visible(
            win: &mut gpui::VisualTestContext,
            label: &str,
        ) -> gpui::Bounds<gpui::Pixels> {
            let deadline = Instant::now() + Duration::from_secs(12);
            loop {
                win.executor().advance_clock(Duration::from_millis(100));
                win.run_until_parked();
                if let Some(bounds) = win.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window
                        .find_all_by_label(label)
                        .into_iter()
                        .find(gpui_kit::test::ElementSnapshot::visible)
                        .map(|item| item.bounds())
                }) {
                    return bounds;
                }
                assert!(Instant::now() < deadline, "missing {label}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let root = test_root("pa-main");
        let (app, mut win) = open_sized_app(cx, &root, 1280., 1000.);
        let baseline = app.update(&mut win, |app, cx| {
            app.screen = Screen::Main;
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(crate::session::Session {
                    access_token: String::new(),
                    email: String::new(),
                    display_name: String::new(),
                    user_id: Some(7),
                }));
            });
            app.pa.owner = Some(7);
            app.prefs.model = flowy_agent::Model::Lite;
            app.pa.route = flowy_agent::CLOUD_TIERS
                .iter()
                .find(|tier| tier.tier == app.prefs.model)
                .copied();
            let agent = &app.studio.read(cx).agent;
            app.pa.connection = Connection::Ready(
                flowy_pa_client::synthetic_client(
                    &root.join("pa"),
                    agent.runtime_handle(),
                )
                .expect("local PA fixture"),
            );
            let baseline = agent.list_sessions().len();
            app.select_navigation("chat", Section::Studio, cx);
            baseline
        });
        settle_frames(&mut win);
        let first = app.read_with(&win, |a, _| a.pa.window().unwrap());
        app.update(&mut win, |a, cx| {
            a.prefs.model = flowy_agent::Model::Local;
            cx.notify();
        });
        settle_frames(&mut win);
        assert!(!first.read_with(&win, |view, _| view.route_current()));
        app.update(&mut win, |a, cx| {
            a.prefs.model = flowy_agent::Model::Lite;
            cx.notify();
        });
        settle_frames(&mut win);
        assert!(first.read_with(&win, |view, _| view.route_current()));
        for input in ["帮我整理SQLite调研文档", "再写一份深圳攻略"]
        {
            app.update(&mut win, |app, cx| {
                app.fill_prompt(input, cx);
                app.send_prompt(cx);
            });
            visible(&mut win, input);
        }
        app.update(&mut win, |a, cx| a.push_section(Section::Library, cx));
        settle_frames(&mut win);
        app.update(&mut win, |a, cx| {
            a.select_navigation("chat", Section::Studio, cx);
        });
        for (file, body) in [
            ("shenzhen.html · v1", "深圳正文\n第三天盐田海鲜粥"),
            ("fts5.md · v1", "# SQLite 正文"),
        ] {
            let button = visible(&mut win, file);
            win.simulate_click(button.center(), gpui::Modifiers::none());
            visible(&mut win, body);
        }
        app.update(&mut win, |app, cx| {
            assert_eq!(app.pa.window().as_ref(), Some(&first));
            assert_eq!(
                app.studio.read(cx).agent.list_sessions().len(),
                baseline
            );
            app.sign_out(cx);
            assert!(app.pa.window().is_none());
            assert_eq!(app.screen, Screen::Login);
        });
    }
}
