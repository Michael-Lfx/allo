//! TC-17 exercises the application's real native save-picker receiver with
//! immutable CSV bytes created by `ArtifactStore`. `TestPlatform` supplies the
//! user's selection; it never reads or writes the suggested Documents folder.

use super::{FlowyApp, Screen, Section, state::ActiveDialog};
use crate::session::SessionStore;
use flowy_agent::{
    ArtifactStore, DeliveryCommit, PrepareArtifact, SessionOrigin,
};
use flowy_library::LibraryEvent;
use gpui::{AppContext as _, Entity, TestAppContext};
use gpui_kit::test::TestQueryExt as _;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const CSV: &[u8] = b"name,total\nalpha,7\nbeta,11\n";
const LEGACY_CATALOG: &[u8] = b"{broken legacy library catalog\n";

struct Fixture {
    root: PathBuf,
    store: ArtifactStore,
    artifact_id: String,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build-test");
        fs::create_dir_all(&base).unwrap();
        let root = loop {
            let candidate = base.join(format!(
                "artifact-save-picker-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    panic!("could not create isolated picker fixture: {error}")
                }
            }
        };
        let output = root.join("turn-output");
        fs::create_dir(&output).unwrap();
        fs::create_dir(root.join("exports")).unwrap();
        fs::write(output.join("report.csv"), CSV).unwrap();
        fs::write(root.join("library.json"), LEGACY_CATALOG).unwrap();
        let store = ArtifactStore::open(root.join("artifacts")).unwrap();
        let receipt = store
            .prepare(PrepareArtifact {
                source_root: output,
                relative_path: "report.csv".into(),
                source_relative_path: "report.csv".into(),
                conversation_import: false,
                session_id: "picker-session".into(),
                submission_id: "picker-submission".into(),
                tool_call_id: "picker-call".into(),
                delivery_key: "csv-report".into(),
                display_name: Some("销售汇总.csv".into()),
                origin: SessionOrigin::Home,
            })
            .unwrap();
        // The fixture supplies the successful durable-history proof. Bytes,
        // receipt, manifests and independent marker use production Store code.
        store
            .recover_commits(&[DeliveryCommit {
                session_id: receipt.session_id.clone(),
                submission_id: receipt.submission_id.clone(),
                artifact_ids: vec![receipt.artifact_id.clone()],
                completed_successfully: true,
                committed_at_ms: receipt.created_at_ms,
                origin: SessionOrigin::Home,
                origin_title_snapshot: "CSV picker fixture".into(),
                dependency: None,
            }])
            .unwrap();
        Self {
            root,
            store,
            artifact_id: receipt.artifact_id,
        }
    }

    fn assert_sources_unchanged(&self) {
        assert_eq!(self.store.read_payload(&self.artifact_id).unwrap(), CSV);
        assert_eq!(
            fs::read(self.root.join("turn-output/report.csv")).unwrap(),
            CSV
        );
        assert_eq!(
            fs::read(self.root.join("library.json")).unwrap(),
            LEGACY_CATALOG,
            "the production library must not load, repair, or rewrite the legacy local-import catalog"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn app_with_loaded_artifact(
    cx: &mut TestAppContext,
    fixture: &Fixture,
) -> Entity<FlowyApp> {
    let (app, _cx) = cx.add_window_view(|window, cx| {
        let mut app = FlowyApp::new(
            SessionStore::new(fixture.root.clone()),
            false,
            window,
            cx,
        );
        app.screen = Screen::Main;
        app.section = Section::Library;
        app.active_dialog = ActiveDialog::None;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    // FlowyApp owns the asynchronous library query; no test-only row is
    // injected into LibraryPanel or the conversation projection.
    cx.run_until_parked();
    cx.update(|cx| {
        let app = app.read(cx);
        let items = &app.library.read(cx).model.items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, fixture.artifact_id);
        assert_eq!(items[0].title, "销售汇总.csv");
    });
    app
}

fn request_save(
    cx: &TestAppContext,
    app: &Entity<FlowyApp>,
    fixture: &Fixture,
) {
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.library_event(
                &LibraryEvent::SaveAsRequested(fixture.artifact_id.clone()),
                cx,
            );
        });
    });
    assert!(
        cx.did_prompt_for_new_path(),
        "the native save-path prompt must actually be requested"
    );
}

fn assert_export_failure(cx: &TestAppContext, app: &Entity<FlowyApp>) {
    cx.update(|cx| {
        assert_eq!(app.read(cx).notice, Some("library.error.export"));
    });
}

#[gpui::test]
fn save_picker_cancellation_creates_no_export(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let app = app_with_loaded_artifact(cx, &fixture);
    request_save(cx, &app, &fixture);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_new_path());
    assert!(
        fs::read_dir(fixture.root.join("exports"))
            .unwrap()
            .next()
            .is_none()
    );
    cx.update(|cx| {
        assert_ne!(app.read(cx).notice, Some("library.error.export"));
    });
    fixture.assert_sources_unchanged();
    drop(app);
    cx.run_until_parked();
}

#[gpui::test]
fn save_picker_exports_snapshot_and_replaces_an_accepted_existing_path(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();
    let app = app_with_loaded_artifact(cx, &fixture);
    let selected = fixture.root.join("exports/exported.csv");
    request_save(cx, &app, &fixture);
    cx.simulate_new_path_selection(|_| Some(selected.clone()));
    cx.run_until_parked();
    assert_eq!(fs::read(&selected).unwrap(), CSV);
    fixture.assert_sources_unchanged();

    fs::write(
        &selected,
        b"existing user file before confirmed replacement",
    )
    .unwrap();
    request_save(cx, &app, &fixture);
    // Returning this existing path models a platform save dialog that accepted
    // its overwrite confirmation. This proves the host copy/replace behavior;
    // it does not substitute for visually checking each OS's native prompt.
    cx.simulate_new_path_selection(|_| Some(selected.clone()));
    cx.run_until_parked();
    assert_eq!(fs::read(&selected).unwrap(), CSV);
    assert_eq!(
        fs::read_dir(fixture.root.join("exports")).unwrap().count(),
        1
    );
    fixture.assert_sources_unchanged();
    drop(app);
    cx.run_until_parked();
}

#[gpui::test]
fn save_picker_rejects_a_directory_destination_and_preserves_existing_data(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();
    let app = app_with_loaded_artifact(cx, &fixture);
    let selected = fixture.root.join("exports/existing-directory.csv");
    fs::create_dir(&selected).unwrap();
    fs::write(selected.join("keep.txt"), b"keep directory contents").unwrap();
    let old_export = fixture.root.join("exports/previous.csv");
    fs::write(&old_export, b"preserve previous export").unwrap();
    request_save(cx, &app, &fixture);
    cx.simulate_new_path_selection(|_| Some(selected.clone()));
    cx.run_until_parked();
    assert_export_failure(cx, &app);
    assert!(flowy_core::fs::is_dir(&selected));
    assert_eq!(
        fs::read(selected.join("keep.txt")).unwrap(),
        b"keep directory contents"
    );
    assert_eq!(fs::read(old_export).unwrap(), b"preserve previous export");
    assert_eq!(
        fs::read_dir(fixture.root.join("exports")).unwrap().count(),
        2,
        "a failed atomic copy must not leave its temporary export beside the destination"
    );
    fixture.assert_sources_unchanged();
    drop(app);
    cx.run_until_parked();
}

#[cfg(windows)]
#[gpui::test]
fn save_picker_reports_a_locked_destination_without_truncating_it(
    cx: &mut TestAppContext,
) {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let app = app_with_loaded_artifact(cx, &fixture);
    let selected = fixture.root.join("exports/locked.csv");
    fs::write(&selected, b"keep locked destination").unwrap();
    let occupied = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&selected)
        .unwrap();
    request_save(cx, &app, &fixture);
    cx.simulate_new_path_selection(|_| Some(selected.clone()));
    cx.run_until_parked();
    assert_export_failure(cx, &app);
    assert_eq!(fs::read(&selected).unwrap(), b"keep locked destination");
    assert_eq!(
        fs::read_dir(fixture.root.join("exports")).unwrap().count(),
        1
    );
    fixture.assert_sources_unchanged();
    drop(occupied);
    drop(app);
    cx.run_until_parked();
}

#[gpui::test]
fn app_startup_guards_pending_queue_and_hydrates_library_override_badge(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();
    let root = fixture.root.join("app-override-e2e");
    fs::create_dir_all(&root).unwrap();
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let seeded = queue
        .accept(None, "startup guard must not drain into mock", 10)
        .unwrap();

    let (app, _cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.active_dialog = ActiveDialog::None;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    for _ in 0..8 {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(40));
        cx.run_until_parked();
    }
    let still_pending = queue.pending().unwrap();
    assert_eq!(still_pending.len(), 1);
    assert_eq!(still_pending[0].id, seeded.id);

    let artifact_id = cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                let session_id = panel.agent.create_session().unwrap();
                panel.open_session(&session_id, cx);
                let output_dir = root
                    .join("sessions")
                    .join("workspaces")
                    .join(&session_id)
                    .join("outputs/submission-app-override");
                fs::create_dir_all(&output_dir).unwrap();
                let deck = output_dir.join("sales.pptx");
                fs::write(
                    &deck,
                    include_bytes!(
                        "../../../flowy-studio/examples/fixtures/preview/sample.pptx"
                    ),
                )
                .unwrap();
                let gate = flowy_agent::delivery::DeliveryStore::new(
                    root.join("delivery"),
                );
                let report = gate
                    .record_report(
                        &deck,
                        vec![flowy_agent::delivery::Issue {
                            code: "ANCHOR_MISSING".into(),
                            field: "S2-target".into(),
                        }],
                        20,
                    )
                    .unwrap();
                let _ = gate
                    .deliver_with(&deck, false, 21, |_bytes| Ok(()))
                    .unwrap();
                panel
                    .agent
                    .override_deliver_artifact(
                        &session_id,
                        &report.id,
                        &deck.display().to_string(),
                    )
                    .expect("override deliver artifact")
            })
        })
    });
    for _ in 0..6 {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(40));
        cx.run_until_parked();
    }
    cx.update(|cx| {
        let app = app.read(cx);
        let items = &app.library.read(cx).model.items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, artifact_id);
        assert!(
            items[0].override_used,
            "LibraryPanel must hydrate permanent override badge from delivery audit"
        );
    });
    drop(app);
    cx.run_until_parked();
}

#[test]
fn default_info_log_records_acceptance_verify_and_delivery_without_secrets() {
    let fixture = Fixture::new();
    let root = fixture.root.join("obs-info-audit");
    let log_dir = root.join("logs");
    fs::create_dir_all(&log_dir).unwrap();
    let guards = flowy_obs::init_tracing(&log_dir, None);

    let secret = "sk-live-secret-token-must-never-appear-in-logs";
    let handle = flowy_agent::AgentHandle::with_config(
        root.clone(),
        flowy_agent::LlmConfig {
            api_key: Some(secret.into()),
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "audit-model".into(),
            provider: "openai".into(),
            ..flowy_agent::LlmConfig::default()
        },
    );
    let boot_deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(20);
    while handle.is_initializing() && std::time::Instant::now() < boot_deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    handle.set_origin_for_new_sessions(flowy_agent::SessionOrigin::Home);

    let receipt = handle
        .accept_deferred("audit acceptance info log")
        .expect("accept deferred");
    let claimed = handle
        .run_accepted_once()
        .expect("claim receipt")
        .expect("one pending receipt");
    let run_deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(20);
    while matches!(
        handle.turn_status(),
        flowy_agent::TurnStatus::Running | flowy_agent::TurnStatus::SavingFiles
    ) && std::time::Instant::now() < run_deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    handle.finish_accepted(true).expect("finish accepted");

    let session_id = claimed.session_id;
    let output_dir = root
        .join("sessions")
        .join("workspaces")
        .join(&session_id)
        .join("outputs/submission-obs-audit");
    fs::create_dir_all(&output_dir).unwrap();
    let deck = output_dir.join("audit.pptx");
    fs::write(
        &deck,
        include_bytes!(
            "../../../flowy-studio/examples/fixtures/preview/sample.pptx"
        ),
    )
    .unwrap();
    let gate = flowy_agent::delivery::DeliveryStore::new(root.join("delivery"));
    let report = gate
        .record_report(
            &deck,
            vec![flowy_agent::delivery::Issue {
                code: "VALUE_MISMATCH".into(),
                field: "S0-title".into(),
            }],
            100,
        )
        .unwrap();
    let _ = gate
        .deliver_with(&deck, false, 101, |_bytes| Ok(()))
        .unwrap();
    let csv = output_dir.join("summary.csv");
    fs::write(&csv, CSV).unwrap();
    let _ = gate
        .deliver_with(&csv, false, 102, |_bytes| Ok(()))
        .unwrap();
    let delivered_id = handle
        .override_deliver_artifact(
            &session_id,
            &report.id,
            &deck.display().to_string(),
        )
        .expect("override deliver");
    assert_ne!(delivered_id, "");

    drop(guards);

    let mut combined_logs = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        let path = entry.unwrap().path();
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with("flowy.log"))
        {
            combined_logs.push_str(&fs::read_to_string(&path).unwrap());
        }
    }
    assert!(
        combined_logs.contains("\"target\":\"flowy.acceptance\""),
        "default INFO log must include flowy.acceptance: {combined_logs}"
    );
    assert!(
        combined_logs.contains(&receipt.id),
        "acceptance log must carry receipt_id: {combined_logs}"
    );
    assert!(
        combined_logs.contains("\"target\":\"flowy.delivery\""),
        "default INFO log must include flowy.delivery: {combined_logs}"
    );
    assert!(
        combined_logs.contains("\"root_session_id\""),
        "INFO business logs must carry root_session_id: {combined_logs}"
    );
    assert!(
        !combined_logs.contains(secret),
        "secret credentials must never appear in logs"
    );
}

#[gpui::test]
fn library_send_to_composer_stages_vision_image_inserts_non_image_and_preserves_lightbox_title(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new();

    // Also publish a real PNG deliverable in the same ArtifactStore.
    let img_dir = fixture.root.join("turn-output");
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    fs::write(img_dir.join("chart.png"), png_bytes).expect("write png");
    let png_receipt = fixture
        .store
        .prepare(PrepareArtifact {
            source_root: img_dir,
            relative_path: "chart.png".into(),
            source_relative_path: "chart.png".into(),
            conversation_import: false,
            session_id: "picker-session".into(),
            submission_id: "picker-submission-img".into(),
            tool_call_id: "picker-call-img".into(),
            delivery_key: "png-chart".into(),
            display_name: Some("架构对比.png".into()),
            origin: SessionOrigin::Home,
        })
        .expect("prepare png artifact");
    fixture
        .store
        .recover_commits(&[DeliveryCommit {
            session_id: png_receipt.session_id.clone(),
            submission_id: png_receipt.submission_id.clone(),
            artifact_ids: vec![png_receipt.artifact_id.clone()],
            completed_successfully: true,
            committed_at_ms: png_receipt.created_at_ms,
            origin: SessionOrigin::Home,
            origin_title_snapshot: "PNG chart fixture".into(),
            dependency: None,
        }])
        .expect("commit png artifact");

    let (app, vcx) = cx.add_window_view(|window, cx| {
        let mut app = FlowyApp::new(
            SessionStore::new(fixture.root.clone()),
            false,
            window,
            cx,
        );
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Library;
        app.active_dialog = ActiveDialog::None;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    vcx.run_until_parked();

    // 1. Non-image CSV deliverable -> canonical `artifact:` @deliverable chip
    //    preserving existing draft text + compiling DeliverableArtifact ref.
    vcx.update(|window, cx| {
        let prompt = app.read(cx).studio.read(cx).prompt.clone();
        prompt.update(cx, |ed, cx| {
            ed.set_value("Analyze report", window, cx);
            ed.set_selected_range(0..7, cx);
        });
    });
    app.update(vcx, |app, cx| {
        app.library_event(
            &LibraryEvent::SendToComposerRequested(fixture.artifact_id.clone()),
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&app, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        let studio = app.studio.read(cx);
        let prompt = studio.prompt.read(cx);
        assert!(
            prompt.value().contains("Analyze"),
            "deliverable insertion must preserve highlighted draft text"
        );
        assert!(
            prompt
                .tokens()
                .iter()
                .any(|span| {
                    span.token().id().as_ref()
                        == format!("artifact:{}", fixture.artifact_id)
                }),
            "deliverable chip must use canonical `artifact:<id>` token ID"
        );
        let compiled = studio.compiled_draft_submission(cx);
        assert!(
            compiled.references.iter().any(|r| matches!(
                r,
                flowy_agent::ContextReference::DeliverableArtifact {
                    artifact_id,
                    ..
                } if artifact_id == &fixture.artifact_id
            )),
            "compiled submission must include DeliverableArtifact reference: {:?}",
            compiled.references
        );
    });

    // 2. Raster PNG deliverable (including rapid double-click) -> stages once
    //    into composer_staged/*.png with staged=true and lands in tray.
    app.update(vcx, |app, cx| {
        app.section = Section::Library;
        app.library_event(
            &LibraryEvent::SendToComposerRequested(
                png_receipt.artifact_id.clone(),
            ),
            cx,
        );
        // Immediate duplicate click while first read is in flight must dedup.
        app.library_event(
            &LibraryEvent::SendToComposerRequested(
                png_receipt.artifact_id.clone(),
            ),
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&app, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        let staged_dir = fixture.root.join("composer_staged");
        let staged_pngs: Vec<PathBuf> = fs::read_dir(&staged_dir)
            .expect("composer_staged created")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
            .collect();
        assert_eq!(
            staged_pngs.len(),
            1,
            "vision PNG artifact must stage once (double-click deduped)"
        );
        assert_eq!(
            fs::read(&staged_pngs[0]).expect("read staged png"),
            png_bytes
        );
        let compiled = app.studio.read(cx).compiled_draft_submission(cx);
        assert_eq!(
            compiled.attachments.len(),
            1,
            "staged PNG must land in composer attachment tray"
        );
        let att = &compiled.attachments[0];
        assert!(att.staged, "Library staged image must carry staged=true");
        assert_eq!(att.display_name, "架构对比.png");
        assert_eq!(att.mime, "image/png");
    });

    // 3. LocalFilePreviewRequest passes display_name through to Lightbox title
    //    and respects allow_send_to_composer = false.
    let opaque_file = fixture.root.join("img-opaque-999.png");
    fs::write(&opaque_file, png_bytes).expect("write opaque file");
    app.update(vcx, |app, cx| {
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest {
                path: opaque_file.to_string_lossy().into_owned(),
                display_name: Some("季度图表.png".into()),
                allow_send_to_composer: false,
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&app, |app, cx| {
        assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
        assert_eq!(
            app.artifact_library.read(cx).preview_title(cx).as_deref(),
            Some("季度图表.png"),
            "Lightbox title must reflect original display_name"
        );
    });
    assert!(
        vcx.debug_bounds("preview-send-to-composer").is_none(),
        "Lightbox opened with allow_send_to_composer=false must hide send button"
    );

    // 4. Managed session_attachments raster image in Lightbox re-stages safely
    //    with staged=true & preserved display_name; managed paste-*.txt hides send.
    let managed_dir = fixture.root.join("session_attachments").join("sess-old");
    fs::create_dir_all(&managed_dir).expect("create managed dir");
    let managed_img = managed_dir.join("img-history-1.png");
    fs::write(&managed_img, png_bytes).expect("write managed png");
    let managed_txt = managed_dir.join("paste-history-1.txt");
    fs::write(&managed_txt, b"pasted snippet").expect("write managed txt");

    app.update(vcx, |app, cx| {
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest {
                path: managed_txt.to_string_lossy().into_owned(),
                display_name: Some("snippet.txt".into()),
                allow_send_to_composer: true,
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("preview-send-to-composer").is_none(),
        "non-image file under session_attachments must hide Send-to-Composer"
    );

    app.update(vcx, |app, cx| {
        app.open_local_file_preview(
            &flowy_studio::LocalFilePreviewRequest {
                path: managed_img.to_string_lossy().into_owned(),
                display_name: Some("历史截图.png".into()),
                allow_send_to_composer: true,
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let send_btn = vcx
        .debug_bounds("preview-send-to-composer")
        .expect("managed vision PNG in Lightbox must expose Send-to-Composer");
    vcx.simulate_click(send_btn.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&app, |app, cx| {
        assert_eq!(app.active_dialog, ActiveDialog::None);
        assert_eq!(app.section, Section::Studio);
        let compiled = app.studio.read(cx).compiled_draft_submission(cx);
        let re_staged = compiled
            .attachments
            .iter()
            .find(|a| a.display_name == "历史截图.png")
            .expect("managed PNG must land in tray with preserved display_name");
        assert!(
            re_staged.staged,
            "re-staged managed PNG must set staged=true so agent sandbox accepts it"
        );
        assert!(
            re_staged.path.starts_with(fixture.root.join("composer_staged")),
            "re-staged managed PNG must live under composer_staged/, got {:?}",
            re_staged.path
        );
    });

    // 5. Full FlowyApp OverlayHost focus test: opening `+` while focus is NOT
    //    on prompt and clicking Mention context must NOT lose `@` popup on Frame N+1.
    vcx.update(|window, cx| {
        window.blur(cx);
        window.draw(cx).clear(cx);
    });
    let add_trigger = vcx
        .debug_bounds("composer-add-trigger")
        .expect("composer + trigger button");
    vcx.simulate_click(add_trigger.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    for _ in 0..40 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let pending = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        if pending == 0 {
            break;
        }
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let mention_center = vcx.update(|window, cx| {
        let lbl = app.read(cx).i18n.t("composer.add_mention_context");
        window
            .find_all_by_role(gpui::Role::Button)
            .into_iter()
            .find(|b| b.label().is_some_and(|l| l == lbl))
            .expect("Mention context button in FlowyApp + menu")
            .bounds()
            .center()
    });
    vcx.simulate_click(mention_center, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.read_entity(&app, |app, cx| {
        assert!(
            app.studio.read(cx).is_composer_completion_open(cx),
            "OverlayHost popup close must NOT steal focus and close @ completion on Frame N+1"
        );
    });

    drop(app);
    vcx.run_until_parked();
}
