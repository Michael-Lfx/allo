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

    let nav = vcx
        .debug_bounds("dock-nav-item")
        .expect("dock-nav-item must be painted");
    assert!(nav.size.width > px(0.));
    assert!(nav.size.height > px(0.));

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
