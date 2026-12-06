use crate::app::{
    FlowyApp, Screen,
    state::ActiveDialog,
    test_support::{
        assert_selector_centered, open_sized_app, settle_frames, test_root,
    },
};
use crate::session::SessionStore;
use flowy_ui::ModalSize;
use gpui::{TestAppContext, px};

#[gpui::test]
fn quick_search_modal_centers_with_24px_inset_and_medium_width(
    cx: &mut TestAppContext,
) {
    let root = test_root("quick-search-modal");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.open_search(cx);
            assert_eq!(app.active_dialog, ActiveDialog::QuickSearch);
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "quick-search-card",
        ModalSize::Medium.max_width(),
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quick_search_list_never_overflows_modal_on_short_and_narrow_viewports(
    cx: &TestAppContext,
) {
    for (width, height, tag) in
        [(800., 500., "800x500"), (900., 640., "900x640")]
    {
        let root = test_root(&format!("quick-search-{tag}"));
        let (app, mut vcx) = open_sized_app(cx, &root, width, height);
        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.update(cx, |ota, _| ota.set_checked(true));
                let agent = app.studio.read(cx).agent.clone();
                for idx in 0..16 {
                    if let Ok(id) = agent.create_session() {
                        let _ = agent.rename_session(
                            &id,
                            &format!("Quarterly planning review {idx}"),
                        );
                    }
                }
                app.open_search(cx);
                assert_eq!(app.active_dialog, ActiveDialog::QuickSearch);
            });
        });
        settle_frames(&mut vcx);

        let card = assert_selector_centered(
            &mut vcx,
            "quick-search-card",
            ModalSize::Medium.max_width(),
        );
        let list = vcx
            .debug_bounds("quick-search-list")
            .unwrap_or_else(|| panic!("{tag}: quick-search-list bounds"));
        assert!(
            list.size.height > px(40.),
            "{tag}: quick-search-list collapsed: {list:?}"
        );
        assert!(
            list.top() >= card.top() - px(0.5)
                && list.bottom() <= card.bottom() + px(0.5)
                && list.left() >= card.left() - px(0.5)
                && list.right() <= card.right() + px(0.5),
            "{tag}: quick-search-list {list:?} overflowed card {card:?}"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
