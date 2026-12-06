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
    let (about_label, home_label, docs_label) =
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.user_menu = true;
            cx.notify();
            (
                app.t("settings.about"),
                app.t("dock.home"),
                app.t("dock.docs"),
            )
        });
    settle_frames(&mut vcx);

    let bounds = vcx
        .debug_bounds("account-menu-bounds")
        .expect("account menu must paint when open");
    assert_eq!(bounds.size.width, px(ACCOUNT_MENU_WIDTH));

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
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
