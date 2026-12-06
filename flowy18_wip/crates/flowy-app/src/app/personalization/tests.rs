use crate::app::{
    Screen, Section, state,
    test_support::{
        assert_modal_tier, open_sized_app, settle_frames, test_root,
    },
};
use flowy_ui::ModalSize;
use gpui::{Modifiers, TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn personalization_canvas_pure_flex_and_more_dialogs_use_medium_modal_shell(
    cx: &TestAppContext,
) {
    let root = test_root("flex-and-modals");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (
        nickname_label,
        occupation_label,
        import_card_label,
        cancel_label,
        import_action_label,
        save_label,
    ) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        cx.notify();
        (
            app.t("more.nickname"),
            app.t("more.occupation"),
            app.t("more.import_card"),
            app.t("more.cancel"),
            app.t("more.import_action"),
            app.t("more.save"),
        )
    });
    settle_frames(&mut vcx);

    let vp = vcx.update(|window, _| window.viewport_size());
    let (nick, occ, card) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        (
            find(&nickname_label),
            find(&occupation_label),
            find(&import_card_label),
        )
    });
    assert!(nick.right() <= vp.width && occ.right() <= vp.width);
    assert!(
        (nick.top() - occ.top()).abs() <= px(1.),
        "wide viewport keeps nickname & occupation on one flex row: {nick:?} vs {occ:?}"
    );

    vcx.simulate_click(card.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |app, _| app.active_dialog),
        state::ActiveDialog::Import
    );
    let import_bounds = vcx
        .debug_bounds("import-memory-dialog-bounds")
        .expect("import modal bounds");
    assert_modal_tier(import_bounds, vp, ModalSize::Medium, "import-dialog");

    let (cancel_b, import_b) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("footer button visible")
                .bounds()
        };
        (find(&cancel_label), find(&import_action_label))
    });
    assert!(
        cancel_b.right() < import_b.left(),
        "alternative cancel must sit left of primary action: {cancel_b:?} vs {import_b:?}"
    );

    app.update(&mut vcx, |app, cx| {
        app.open_knowledge_dialog(cx);
    });
    settle_frames(&mut vcx);
    let knowledge_bounds = vcx
        .debug_bounds("add-knowledge-dialog-bounds")
        .expect("knowledge modal bounds");
    assert_modal_tier(
        knowledge_bounds,
        vp,
        ModalSize::Medium,
        "knowledge-dialog",
    );

    let (cancel_k, save_k) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("knowledge footer button visible")
                .bounds()
        };
        (find(&cancel_label), find(&save_label))
    });
    assert!(
        cancel_k.right() < save_k.left(),
        "alternative cancel must sit left of primary save: {cancel_k:?} vs {save_k:?}"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn personalization_identity_wraps_cleanly_in_narrow_stage(cx: &TestAppContext) {
    let root = test_root("narrow-wrap");
    let (app, mut vcx) = open_sized_app(cx, &root, 680., 640.);
    let (nickname_label, occupation_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::More;
        app.dock_visible = true;
        cx.notify();
        (app.t("more.nickname"), app.t("more.occupation"))
    });
    settle_frames(&mut vcx);

    let vp = vcx.update(|window, _| window.viewport_size());
    let (nick, occ) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        (find(&nickname_label), find(&occupation_label))
    });
    assert!(
        occ.top() > nick.bottom(),
        "narrow stage must wrap occupation below nickname: {nick:?} vs {occ:?}"
    );
    assert!(nick.right() <= vp.width && occ.right() <= vp.width);

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
