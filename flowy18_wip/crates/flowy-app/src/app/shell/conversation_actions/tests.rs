use crate::app::{
    FlowyApp, Screen,
    state::ActiveDialog,
    test_support::{
        assert_modal_tier, open_sized_app, settle_frames, test_root,
    },
};
use crate::session::SessionStore;
use flowy_ui::{ControlSize, ModalSize};
use gpui::TestAppContext;
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn delayed_delete_completion_preserves_other_dialog_and_new_request(
    cx: &mut TestAppContext,
) {
    let root = test_root("delayed-delete");
    let (app, _vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    let first = cx.update(|cx| {
        app.update(cx, |app, cx| {
            let dialog = app
                .conversation_actions
                .update(cx, |ctrl, cx| ctrl.open_delete("first".into(), cx));
            assert_eq!(dialog, Some(ActiveDialog::ConversationDelete));
            app.active_dialog = ActiveDialog::ConversationDelete;
            app.conversation_actions
                .update(
                    cx,
                    super::ConversationActionController::begin_delete_for_test,
                )
                .unwrap()
        })
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.close_overlay("conversation-delete", cx);
            assert_eq!(app.active_dialog, ActiveDialog::ConversationDelete);
            app.active_dialog = ActiveDialog::None;
            let second_attempt = app
                .conversation_actions
                .update(cx, |ctrl, cx| ctrl.open_delete("second".into(), cx));
            assert_eq!(second_attempt, None);
            app.active_dialog = ActiveDialog::Settings;
        });
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            let events = app.conversation_actions.update(cx, |ctrl, cx| {
                ctrl.finish_delete_for_test(&first, Ok(()), cx)
            });
            app.apply_conversation_action_events(&events, cx);
            assert_eq!(app.active_dialog, ActiveDialog::Settings);
            assert!(!app.conversation_actions.read(cx).is_delete_busy());
        });
    });
    let second = cx.update(|cx| {
        app.update(cx, |app, cx| {
            let dialog = app
                .conversation_actions
                .update(cx, |ctrl, cx| ctrl.open_delete("second".into(), cx));
            assert_eq!(dialog, Some(ActiveDialog::ConversationDelete));
            app.active_dialog = ActiveDialog::ConversationDelete;
            app.conversation_actions
                .update(
                    cx,
                    super::ConversationActionController::begin_delete_for_test,
                )
                .unwrap()
        })
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            let stale_events =
                app.conversation_actions.update(cx, |ctrl, cx| {
                    ctrl.finish_delete_for_test(
                        &first,
                        Err("notice.session_storage_failed"),
                        cx,
                    )
                });
            app.apply_conversation_action_events(&stale_events, cx);
            assert_eq!(app.active_dialog, ActiveDialog::ConversationDelete);
            assert_eq!(
                app.conversation_actions.read(cx).delete_target_id(),
                Some("second")
            );
            assert!(app.conversation_actions.read(cx).is_delete_busy());
            assert_eq!(app.conversation_actions.read(cx).delete_error(), None);

            let fail_events =
                app.conversation_actions.update(cx, |ctrl, cx| {
                    ctrl.finish_delete_for_test(
                        &second,
                        Err("notice.agent_busy"),
                        cx,
                    )
                });
            app.apply_conversation_action_events(&fail_events, cx);
            assert_eq!(
                app.conversation_actions.read(cx).delete_error(),
                Some("notice.agent_busy")
            );
            assert!(!app.conversation_actions.read(cx).is_delete_busy());
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn rename_and_delete_modals_use_compact_modal_shell_centered_with_footer_order(
    cx: &TestAppContext,
) {
    let root = test_root("conversation-modals");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (
        rename_title,
        cancel_label,
        save_label,
        delete_label,
        close_label,
        expected_input_h,
    ) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.open_conversation_rename("s-1", cx);
        (
            app.t("chat.rename_title"),
            app.t("library.cancel"),
            app.t("library.save"),
            app.t("chat.delete"),
            app.t("ui.close"),
            app.theme.control_height(ControlSize::Medium),
        )
    });
    settle_frames(&mut vcx);

    let vp = vcx.update(|window, _| window.viewport_size());
    let rename_bounds = vcx
        .debug_bounds("conversation-rename-card-bounds")
        .expect("rename modal bounds");
    assert_modal_tier(
        rename_bounds,
        vp,
        ModalSize::Compact,
        "conversation-rename",
    );

    let (input_b, cancel_r, save_r) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        let input_b = window
            .find_all_by_label(&rename_title)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .map(|snap| snap.bounds())
            .find(|bounds| bounds.size.height == expected_input_h)
            .expect("rename TextField visible at control height");
        (input_b, find(&cancel_label), find(&save_label))
    });
    assert_eq!(input_b.size.height, expected_input_h);
    assert!(
        cancel_r.right() < save_r.left(),
        "cancel must sit left of save: {cancel_r:?} vs {save_r:?}"
    );

    app.update(&mut vcx, |app, cx| {
        let dialog = app
            .conversation_actions
            .update(cx, |ctrl, cx| ctrl.open_delete("s-1".into(), cx));
        assert_eq!(dialog, Some(ActiveDialog::ConversationDelete));
        app.activate_dialog(ActiveDialog::ConversationDelete, cx);
    });
    settle_frames(&mut vcx);

    let delete_bounds = vcx
        .debug_bounds("conversation-delete-card-bounds")
        .expect("delete modal bounds");
    assert_modal_tier(
        delete_bounds,
        vp,
        ModalSize::Compact,
        "conversation-delete",
    );

    let (cancel_d, confirm_d, close_visible_idle) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing {label:?}"))
                .bounds()
        };
        let close_visible = window
            .find_all_by_label(&close_label)
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible);
        (find(&cancel_label), find(&delete_label), close_visible)
    });
    assert!(close_visible_idle, "close button should appear when idle");
    assert!(
        cancel_d.right() < confirm_d.left(),
        "cancel must sit left of danger delete: {cancel_d:?} vs {confirm_d:?}"
    );

    app.update(&mut vcx, |app, cx| {
        assert!(
            app.conversation_actions
                .update(
                    cx,
                    super::ConversationActionController::begin_delete_for_test
                )
                .is_some()
        );
        cx.notify();
    });
    settle_frames(&mut vcx);
    let close_visible_busy = vcx.update(|window, _| {
        window
            .find_all_by_label(&close_label)
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible)
    });
    assert!(
        !close_visible_busy,
        "close button must be omitted while conversation delete is busy"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
