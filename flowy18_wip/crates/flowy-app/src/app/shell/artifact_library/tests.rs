use crate::app::{
    FlowyApp, Screen, state::ActiveDialog, test_support::test_root,
};
use crate::session::SessionStore;
use flowy_library::PreviewEvent;
use gpui::TestAppContext;

#[gpui::test]
fn local_file_fullscreen_preview_loads_md_and_pdf_and_releases_cleanly(
    cx: &mut TestAppContext,
) {
    let root = test_root("local-preview");
    let md_path = root.join("notes.md");
    let pdf_path = root.join("sample.pdf");
    std::fs::write(&md_path, "# Release Notes\n\nAll green.").unwrap();
    std::fs::write(
        &pdf_path,
        include_bytes!(
            "../../../../../flowy-studio/examples/fixtures/preview/sample.pdf"
        ),
    )
    .unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.run_until_parked();

    // Missing file reports an error notice without opening modal preview.
    app.update(cx, |app, cx| {
        app.screen = Screen::Main;
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest::new(
                root.join("missing.md").to_string_lossy().into_owned(),
            ),
            cx,
        );
        assert_eq!(app.active_dialog, ActiveDialog::None);
        assert_eq!(app.notice, Some("library.error.missing"));

        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest::new(
                md_path.to_string_lossy().into_owned(),
            ),
            cx,
        );
        assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.update(cx, |app, cx| {
        let view = app
            .artifact_library
            .read(cx)
            .preview_view()
            .cloned()
            .expect("md view");
        assert!(view.read(cx).is_loaded());
        assert_eq!(view.read(cx).load_error(), None);
    });
    assert!(
        cx.debug_bounds("preview-open-default").is_some(),
        "local preview must paint default-open control"
    );
    assert!(
        cx.debug_bounds("preview-save-as").is_none(),
        "local preview must hide artifact-only Save As button"
    );
    let dialog_bounds = cx
        .debug_bounds("library-preview-dialog")
        .expect("PreviewPanel ModalShell bounds via artifact_preview_layer");
    let viewport = cx.update(|window, _| window.viewport_size());
    assert!(
        dialog_bounds.left() >= flowy_ui::MODAL_VIEWPORT_INSET - gpui::px(0.5)
            && viewport.width - dialog_bounds.right()
                >= flowy_ui::MODAL_VIEWPORT_INSET - gpui::px(0.5)
            && (dialog_bounds.left()
                - (viewport.width - dialog_bounds.right()))
            .abs()
                <= gpui::px(2.),
        "artifact preview modal must stay centered with 24px inset: bounds={dialog_bounds:?}, viewport={viewport:?}"
    );
    assert!(
        dialog_bounds.size.width <= gpui::px(960.)
            && dialog_bounds.size.height > gpui::px(200.),
        "artifact preview modal dimensions out of range: {dialog_bounds:?}"
    );

    // Open local PDF full-screen, ensure document loads cleanly, then close.
    app.update(cx, |app, cx| {
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest::new(
                pdf_path.to_string_lossy().into_owned(),
            ),
            cx,
        );
        assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.update(cx, |app, cx| {
        let view = app
            .artifact_library
            .read(cx)
            .preview_view()
            .cloned()
            .expect("pdf view");
        assert!(view.read(cx).is_loaded());
        assert_eq!(view.read(cx).load_error(), None);
        let events = app.artifact_library.update(cx, |coord, cx| {
            coord.dispatch_preview_event_for_test(&PreviewEvent::Close, cx)
        });
        app.apply_artifact_library_events(&events, cx);
        assert_eq!(app.active_dialog, ActiveDialog::None);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.update(cx, |app, cx| {
        let coord = app.artifact_library.read(cx);
        assert!(coord.preview_view().is_none());
        assert!(!coord.has_preview_source());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stale_deferred_preview_events_never_clobber_newer_preview_or_run_signed_out(
    cx: &mut TestAppContext,
) {
    use super::ArtifactLibraryEvent;

    let root = test_root("preview-stale-fence");
    let first_md = root.join("first.md");
    let second_md = root.join("second.md");
    std::fs::write(&first_md, "# First").unwrap();
    std::fs::write(&second_md, "# Second").unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.run_until_parked();

    app.update(cx, |app, cx| {
        app.screen = Screen::Main;
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest::new(
                first_md.to_string_lossy().into_owned(),
            ),
            cx,
        );
        let stale_close = app.artifact_library.update(cx, |coord, cx| {
            coord.dispatch_preview_event_for_test(&PreviewEvent::Close, cx)
        });
        let stale_req = match stale_close.as_slice() {
            [ArtifactLibraryEvent::ClosePreviewDialog(req)] => *req,
            other => panic!("expected ClosePreviewDialog, got {other:?}"),
        };

        // Preview #2 opens synchronously before Preview #1's deferred close lands.
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest::new(
                second_md.to_string_lossy().into_owned(),
            ),
            cx,
        );
        assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);

        // Stale ClosePreviewDialog(req_1) must not clobber Preview #2.
        app.apply_artifact_library_events(&stale_close, cx);
        assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
        assert_eq!(
            app.artifact_library.read(cx).preview_title(cx).as_deref(),
            Some("second.md")
        );

        // Stale SendToComposer / LocateSource from Preview #1 must also be dropped.
        let nav_before = app
            .artifact_library
            .read(cx)
            .artifact_navigation_generation();
        let send_before =
            app.artifact_library.read(cx).send_to_composer_generation();
        app.on_artifact_library_event(
            &ArtifactLibraryEvent::PreviewLocateSourceRequested {
                request_id: stale_req,
                session_id: "s-1".into(),
                artifact_id: "a-1".into(),
            },
            cx,
        );
        app.on_artifact_library_event(
            &ArtifactLibraryEvent::PreviewSendToComposerRequested(stale_req),
            cx,
        );
        assert_eq!(
            app.artifact_library
                .read(cx)
                .artifact_navigation_generation(),
            nav_before
        );
        assert_eq!(
            app.artifact_library.read(cx).send_to_composer_generation(),
            send_before
        );

        // After sign_out, even a matching-request locate/send must not run on Login.
        let req2 = app.artifact_library.read(cx).preview_request_id();
        app.sign_out(cx);
        assert_eq!(app.screen, Screen::Login);
        let nav_after_signout = app
            .artifact_library
            .read(cx)
            .artifact_navigation_generation();
        app.on_artifact_library_event(
            &ArtifactLibraryEvent::PreviewLocateSourceRequested {
                request_id: req2,
                session_id: "s-1".into(),
                artifact_id: "a-1".into(),
            },
            cx,
        );
        assert_eq!(
            app.artifact_library
                .read(cx)
                .artifact_navigation_generation(),
            nav_after_signout
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
