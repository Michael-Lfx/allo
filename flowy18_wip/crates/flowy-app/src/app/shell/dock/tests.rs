use crate::app::{FlowyApp, Screen, test_support::test_root};
use crate::session::SessionStore;
use gpui::{TestAppContext, px};

#[gpui::test]
fn dock_paints_main_nav_rows_cleanly(cx: &mut TestAppContext) {
    let root = test_root("dock-render");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            cx.notify();
        });
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    vcx.run_until_parked();

    assert!(
        vcx.debug_bounds("dock-nav-item").is_none(),
        "A2 shell must not paint legacy dock-nav-item"
    );
    for selector in [
        "a2-shell-top-bar",
        "a2-tasks-trigger",
        "a2-search-trigger",
        "user-avatar-trigger",
    ] {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} must be painted"));
        assert!(bounds.size.width > px(0.), "{selector} width must be > 0");
        assert!(bounds.size.height > px(0.), "{selector} height must be > 0");
    }
    let tasks_trigger = vcx
        .debug_bounds("a2-tasks-trigger")
        .expect("a2-tasks-trigger bounds");
    vcx.simulate_click(tasks_trigger.center(), gpui::Modifiers::none());
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    vcx.run_until_parked();
    let drawer = vcx
        .debug_bounds("task-drawer-popover")
        .expect("clicking a2-tasks-trigger must paint task-drawer-popover");
    assert!(drawer.size.width > px(0.) && drawer.size.height > px(0.));

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dock_snapshot_projects_from_studio_read_snapshot_without_agent_handle() {
    let mut read_snap = flowy_studio::StudioReadSnapshot {
        active_session_id: Some("router-1".to_owned()),
        sessions: vec![
            flowy_studio::StudioSessionSnapshot {
                summary: flowy_agent::SessionSummary {
                    id: "archived-0".to_owned(),
                    title: "Archived".to_owned(),
                    updated_at: 3_000,
                    project_id: None,
                    workspace_root: None,
                    pinned: false,
                    archived: true,
                },
                role: flowy_agent::SessionRole::Standard,
                status: flowy_agent::TurnStatus::Idle,
                heartbeat: None,
                preview: Some("Should be skipped".to_owned()),
                child_works: Vec::new(),
                own_pending_cards: Vec::new(),
            },
            flowy_studio::StudioSessionSnapshot {
                summary: flowy_agent::SessionSummary {
                    id: "router-1".to_owned(),
                    title: "Active Router".to_owned(),
                    updated_at: 2_000,
                    project_id: None,
                    workspace_root: None,
                    pinned: true,
                    archived: false,
                },
                role: flowy_agent::SessionRole::Router,
                status: flowy_agent::TurnStatus::Idle,
                heartbeat: None,
                preview: Some("Chief summary line".to_owned()),
                child_works: Vec::new(),
                own_pending_cards: Vec::new(),
            },
        ],
        ..flowy_studio::StudioReadSnapshot::default()
    };
    read_snap
        .worker_root_ids
        .insert("worker-9".to_owned(), "router-1".to_owned());
    read_snap.busy_session_ids.insert("worker-9".to_owned());

    let dock =
        super::DockSessionSnapshot::from_studio_read_snapshot(&read_snap);
    assert_eq!(dock.sessions.len(), 2);
    assert_eq!(dock.active_session.as_deref(), Some("router-1"));
    assert_eq!(
        dock.busy_ids,
        vec!["router-1".to_owned(), "worker-9".to_owned()]
    );
    assert_eq!(read_snap.chief_preview(), Some("Chief summary line"));
}
