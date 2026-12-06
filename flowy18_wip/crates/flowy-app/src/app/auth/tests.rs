use crate::app::{
    FlowyApp, Screen,
    state::{ActiveDialog, LegalDoc, LoginPhase, LoginStep},
    test_support::{
        assert_selector_centered, open_sized_app, settle_frames, test_root,
    },
};
use crate::session::SessionStore;
use flowy_ui::{ControlSize, ModalSize};
use gpui::{TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn login_legal_modal_centers_with_24px_inset_and_closes_cleanly(
    cx: &mut TestAppContext,
) {
    let root = test_root("login-modal");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.screen, Screen::Login);
            app.active_dialog = ActiveDialog::Legal(LegalDoc::Terms);
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "legal-dialog",
        ModalSize::Medium.max_width(),
    );

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.close_legal(cx);
            assert_eq!(app.active_dialog, ActiveDialog::None);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn otp_is_locked_while_verifying_and_login_buttons_match_large_control_height(
    cx: &TestAppContext,
) {
    let root = test_root("login-otp-lock");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    let (send_label, resend_label, expected_large_h) =
        app.update(&mut vcx, |app, _cx| {
            assert_eq!(app.screen, Screen::Login);
            (
                app.t("login.send_code"),
                app.t("login.resend_code"),
                app.theme.control_height(ControlSize::Large),
            )
        });
    settle_frames(&mut vcx);

    let sign_in_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&send_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("sign-in button visible")
            .bounds()
    });
    assert_eq!(sign_in_bounds.size.height, expected_large_h);
    assert!(
        sign_in_bounds.size.width >= px(280.),
        "form CTA crushed at 900x640: {sign_in_bounds:?}"
    );

    app.update(&mut vcx, |app, cx| {
        let code = app.auth.update(cx, |auth, _| {
            auth.set_otp_state_for_test(
                LoginStep::Otp,
                LoginPhase::Idle,
                0,
                Some("req-1".into()),
                "123456".into(),
            );
            auth.code().clone()
        });
        app.set_input_text(&code, "123456", cx);
        cx.notify();
    });
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("otp-editable").is_some());
    assert!(vcx.debug_bounds("otp-locked").is_none());

    let resend_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&resend_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("resend button visible")
            .bounds()
    });
    assert_eq!(resend_bounds.size.height, expected_large_h);

    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.auth.update(cx, |auth, cx| {
                auth.set_phase_for_test(LoginPhase::Verifying);
                let code = auth.code().clone();
                code.update(cx, |state, cx| {
                    state.set_value("123456", window, cx);
                });
            });
            cx.notify();
        });
    });
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("otp-locked").is_some());
    assert!(vcx.debug_bounds("otp-editable").is_none());

    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let (before_gen, before_attempted, code) = {
                let auth = app.auth.read(cx);
                (
                    auth.generation_for_test(),
                    auth.attempted_code_for_test().to_owned(),
                    auth.code().clone(),
                )
            };
            code.update(cx, |state, cx| {
                state.set_value("999999abc", window, cx);
            });
            app.on_otp_changed(cx);
            let auth = app.auth.read(cx);
            assert_eq!(auth.generation_for_test(), before_gen);
            assert_eq!(auth.attempted_code_for_test(), before_attempted);
            assert_eq!(auth.code().read(cx).value(), "999999abc");
        });
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
