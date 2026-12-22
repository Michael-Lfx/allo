use super::ACCOUNT_MENU_WIDTH;
use crate::app::{
    Screen,
    test_support::{open_sized_app, settle_frames, test_root},
};
use gpui::{TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn account_menu_renders_refined_width_and_omits_about_row(cx: &TestAppContext) {
    let root = test_root("account-menu");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (about_label, home_label, docs_label, moved_labels) =
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.user_menu = true;
            cx.notify();
            (
                app.t("settings.about"),
                app.t("dock.home"),
                app.t("dock.docs"),
                [
                    app.t("dock.skill_market"),
                    app.t("notifications.title"),
                    app.t("dock.automation"),
                    app.t("dock.board"),
                    app.t("dock.settings"),
                ],
            )
        });
    settle_frames(&mut vcx);

    let bounds = vcx
        .debug_bounds("account-menu-bounds")
        .expect("account menu must paint when open");
    assert_eq!(bounds.size.width, px(ACCOUNT_MENU_WIDTH));
    let avatar = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger must paint in A2 top bar");
    assert!(
        bounds.top() >= avatar.bottom() - px(1.) && bounds.right() <= px(1280.),
        "account menu {bounds:?} must anchor downward from avatar {avatar:?} inside 1280px viewport"
    );

    vcx.update(|window, _| {
        assert!(
            window.find_all_by_label(&about_label).is_empty(),
            "About row must be removed from account menu"
        );
        assert!(
            !window.find_all_by_label(&home_label).is_empty(),
            "Home link must remain in account menu"
        );
        assert!(
            !window.find_all_by_label(&docs_label).is_empty(),
            "Docs link must remain in account menu"
        );
        for label in &moved_labels {
            assert!(
                !window.find_all_by_label(label).is_empty(),
                "A2 moved entry {label:?} must be present in account menu"
            );
        }
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
