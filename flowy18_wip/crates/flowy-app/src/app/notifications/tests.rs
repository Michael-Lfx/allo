use super::popover_view::{
    NOTIFICATION_POPOVER_HEIGHT, NOTIFICATION_POPOVER_WIDTH,
};
use crate::app::{
    Screen,
    settings::Page,
    test_support::{open_sized_app, settle_frames, test_root},
};
use crate::notifications::{
    NotificationAction, NotificationItem, NotificationKind, NotificationTab,
};
use gpui::{TestAppContext, px};

#[gpui::test]
fn notification_popover_stays_fixed_372x440_across_tabs_and_narrow_max_dock(
    cx: &TestAppContext,
) {
    let root = test_root("notif-popover-bounds");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.prefs.dock_width = flowy_ui::DOCK_MAX_WIDTH;
        app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: NotificationItem::session_result_key("s1", "m1"),
                kind: NotificationKind::SessionCompleted,
                title: "Q4 PPT".into(),
                summary: "Delivered 2 files".into(),
                created_at_ms: 9_000_000_000_000,
                read: false,
                root_session_id: Some("s1".into()),
                action: NotificationAction::Session {
                    root_session_id: "s1".into(),
                },
            },
            false,
        );
        app.notifications.set_popover_open(true);
        cx.notify();
    });
    settle_frames(&mut vcx);

    let all_bounds = vcx
        .debug_bounds("notification-popover-bounds")
        .expect("notification popover must render on All tab");
    let all_header = vcx
        .debug_bounds("notification-popover-header")
        .expect("header bounds on All tab");
    assert_eq!(all_bounds.size.width, px(NOTIFICATION_POPOVER_WIDTH));
    assert_eq!(all_bounds.size.height, px(NOTIFICATION_POPOVER_HEIGHT));
    assert!(
        all_bounds.right() <= px(900.),
        "372px popover beside 360px dock must stay inside 900px viewport: {all_bounds:?}"
    );
    assert!(
        all_bounds.top() >= px(0.) && all_bounds.bottom() <= px(640.),
        "440px popover must stay vertically inside 640px viewport: {all_bounds:?}"
    );

    // Switch to empty SystemNotices tab: outer dimensions & header Y must not shift.
    app.update(&mut vcx, |app, cx| {
        app.select_notification_tab(NotificationTab::SystemNotices, cx);
    });
    settle_frames(&mut vcx);

    let empty_bounds = vcx
        .debug_bounds("notification-popover-bounds")
        .expect("notification popover must render on empty SystemNotices tab");
    let empty_header = vcx
        .debug_bounds("notification-popover-header")
        .expect("header bounds on SystemNotices tab");
    assert_eq!(empty_bounds.size, all_bounds.size);
    assert_eq!(empty_header.origin, all_header.origin);
    assert_eq!(empty_header.size, all_header.size);

    // Collapsing the dock immediately closes the popover.
    app.update(&mut vcx, |app, cx| {
        app.toggle_dock(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
        assert!(!app.user_menu);
    });

    // Reopen dock + popover, then navigate via section switch: popover must close.
    app.update(&mut vcx, |app, cx| {
        app.toggle_dock(cx);
        app.notifications.set_popover_open(true);
        app.select_navigation("library", crate::app::Section::Library, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
    });

    // Reopen popover, then open Settings modal: popover must close cleanly.
    app.update(&mut vcx, |app, cx| {
        app.notifications.set_popover_open(true);
        app.open_settings_page(Page::About, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
