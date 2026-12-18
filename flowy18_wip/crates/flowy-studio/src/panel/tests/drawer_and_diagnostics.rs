use super::super::*;
use super::submission_panel;
use crate::drawer::PreviewBody;
use crate::feed::OpenDeliverables;
use flowy_agent::FileEntry;
use gpui::{TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

#[gpui::test]
fn drawer_blocks_overturned_history_clicks_preserves_turn_snapshot_and_evicts_failed_preview(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy_studio_drawer_settlement");
    let work_dir = root.join("work");
    std::fs::create_dir_all(&work_dir).expect("create work dir");
    let a_path = work_dir.join("alpha.md");
    let b_path = work_dir.join("beta.md");
    std::fs::write(&a_path, "alpha preview").expect("write alpha");
    std::fs::write(&b_path, "beta preview").expect("write beta");
    let a_str = a_path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let a_variant =
        format!(r"\\?\{}", a_str.to_ascii_uppercase().replace('\\', "/"));
    #[cfg(not(windows))]
    let a_variant = format!("{}/.//alpha.md", work_dir.display());
    let b_str = b_path.to_string_lossy().into_owned();

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let entry_a = FileEntry {
        path: a_str.clone(),
        change: flowy_agent::FileChangeKind::Add,
        added: 1,
        removed: 0,
        binary: false,
    };
    let entry_b = FileEntry {
        path: b_str.clone(),
        change: flowy_agent::FileChangeKind::Add,
        added: 1,
        removed: 0,
        binary: false,
    };
    let verify_line =
        |id: &str, path: &str, ok: bool| flowy_agent::ChatLine::Verification {
            report_id: id.into(),
            artifact_path: path.into(),
            artifact_hash: format!("hash-{id}"),
            ok,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        };

    // 1. User pins Turn 1 snapshot [A]; Turn 2 delivers independent [B];
    //    sync must preserve [A] instead of kicking user to [B].
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("create session");
        panel.open_session(&sid, cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid.clone()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            cx.emit(OpenDeliverables(vec![entry_a.clone()]));
        });
        cx.notify();
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(panel.drawer.read(cx).drawer_open);
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .deliverables
                .as_ref()
                .map(crate::drawer::DeliverablesSource::files),
            Some(&[entry_a.clone()][..])
        );

        // Turn 2 adds B while Turn 1 snapshot is pinned open.
        let sid = panel.agent.active_session_id().unwrap();
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b.clone()],
                        },
                        verify_line("r2", &b_str, true),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.sync_drawer_files(cx);
        assert_eq!(
            panel.drawer.read(cx).deliverables,
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(vec![
                entry_a.clone(),
            ])),
            "live sync must not overwrite pinned historical turn snapshot"
        );
        assert_eq!(panel.deliverable_count(cx), 1);

        // Start previewing A, then Turn 3 fails verification on A via variant path.
        panel.set_preview_file(Some(a_str.clone()), cx);
        assert_eq!(
            panel.drawer.read(cx).preview_state.file.as_deref(),
            Some(a_str.as_str())
        );
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(matches!(
            panel.drawer.read(cx).preview_state.body(),
            Some(PreviewBody::Markdown(_))
        ));

        let sid = panel.agent.active_session_id().unwrap();
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b.clone()],
                        },
                        verify_line("r2", &b_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 3".into(),
                            message_id: None,
                            submission: None,
                        },
                        verify_line("r3", &a_variant, false),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.sync_drawer_files(cx);
        assert!(
            panel.drawer.read(cx).preview_state.file.is_none()
                && panel.drawer.read(cx).preview_state.body().is_none(),
            "active preview must be evicted when later turn fails verification"
        );
        assert!(panel.drawer.read(cx).deliverables.is_none());
        assert_eq!(panel.notice, Some("verify.card.failed"));

        // Attempting to re-open historical FileChanges([A]) or preview A is blocked.
        panel.close_drawer(cx);
        panel.emit_notice(None, cx);
        panel.open_deliverables(vec![entry_a.clone()], cx);
        assert!(!panel.drawer.read(cx).drawer_open);
        assert_eq!(panel.notice, Some("verify.card.failed"));

        panel.emit_notice(None, cx);
        panel.set_preview_file(Some(a_str.clone()), cx);
        assert!(panel.drawer.read(cx).preview_state.file.is_none());
        assert_eq!(panel.notice, Some("verify.card.failed"));
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_workbench_async_preview_fix_in_chat_and_scope_switching(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-workbench");
    let _ = std::fs::remove_dir_all(&root);
    let work_dir = root.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let file_a = work_dir.join("alpha.md");
    let file_b = work_dir.join("beta.csv");
    let file_bad = work_dir.join("broken.csv");
    std::fs::write(&file_a, "# Alpha Report\nDone.").unwrap();
    std::fs::write(&file_b, "col,val\nok,1\n").unwrap();
    std::fs::write(&file_bad, "col,val\nbad,0\n").unwrap();
    let a_str = file_a.to_string_lossy().into_owned();
    let b_str = file_b.to_string_lossy().into_owned();
    let bad_str = file_bad.to_string_lossy().into_owned();

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().unwrap();
        panel.agent.select_session(&sid).unwrap();
        let entry_a = flowy_agent::FileEntry {
            path: a_str.clone(),
            change: flowy_agent::FileChangeKind::Add,
            added: 2,
            removed: 0,
            binary: false,
        };
        let entry_b = flowy_agent::FileEntry {
            path: b_str.clone(),
            change: flowy_agent::FileChangeKind::Add,
            added: 2,
            removed: 0,
            binary: false,
        };
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a],
                        },
                        flowy_agent::ChatLine::Verification {
                            report_id: "r1".into(),
                            artifact_path: a_str.clone(),
                            artifact_hash: "11111111".into(),
                            ok: true,
                            issues: Vec::new(),
                            semantic_hint: None,
                            override_used: false,
                            provenance_warnings: Vec::new(),
                            source_session_id: None,
                        },
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b],
                        },
                        flowy_agent::ChatLine::Verification {
                            report_id: "r-bad".into(),
                            artifact_path: bad_str.clone(),
                            artifact_hash: "22222222".into(),
                            ok: false,
                            issues: vec![flowy_agent::VerificationIssue {
                                code: "formula_error".into(),
                                field: "Sheet1!B2".into(),
                            }],
                            semantic_hint: None,
                            override_used: false,
                            provenance_warnings: Vec::new(),
                            source_session_id: None,
                        },
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });

        // Toggle drawer captures both failed banner & latest workspace items.
        panel.toggle_deliverables(cx);
        assert!(panel.drawer.read(cx).drawer_open);
        assert!(panel.feed.read(cx).has_trace_attention());
        assert_eq!(panel.feed.read(cx).failed_verifications().len(), 1);
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .visible_workspace_deliverables(cx)
                .len(),
            1,
            "Latest scope shows only turn 2 settled beta.csv"
        );

        // Switch to All scope -> surfaces alpha.md + beta.csv.
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_deliverables_view_scope(
                crate::drawer::DeliverablesFilterMode::All,
                cx,
            );
        });
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .visible_workspace_deliverables(cx)
                .len(),
            2
        );

        // Rapid async preview switch A -> B cancels stale A load.
        panel.set_preview_file(Some(a_str.clone()), cx);
        panel.set_preview_file(Some(b_str.clone()), cx);
        assert_eq!(
            panel.drawer.read(cx).preview_state.file.as_deref(),
            Some(b_str.as_str())
        );
        assert!(matches!(
            panel.drawer.read(cx).preview_state.body(),
            Some(PreviewBody::Loading)
        ));
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(
            panel.drawer.read(cx).preview_state.file.as_deref(),
            Some(b_str.as_str())
        );
        assert!(matches!(
            panel.drawer.read(cx).preview_state.body(),
            Some(PreviewBody::Table { .. })
        ));
        assert!(
            !panel.drawer.read(cx).deliverable_statuses.is_empty(),
            "background metadata probe populates cached file statuses"
        );

        // Fix in chat fills empty prompt, then preserves non-empty draft as quote.
        panel.request_fix_in_chat(
            "Sheet1!B2".into(),
            Some(bad_str.clone()),
            None,
            cx,
        );
        assert!(
            panel.prompt_text(cx).contains("broken.csv"),
            "empty prompt filled with fix request"
        );
        assert!(panel.active_quote.is_none());

        panel.set_prompt_text("keep my draft", cx);
        panel.request_fix_in_chat("Sheet1!B2".into(), Some(bad_str), None, cx);
        assert_eq!(panel.prompt_text(cx), "keep my draft");
        assert!(
            panel
                .active_quote
                .as_ref()
                .is_some_and(|q| q.excerpt.contains("broken.csv")),
            "existing draft must stay intact while fix context moves to quote"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn set_artifacts_with_open_drawer_and_empty_workspace_files_notifies_panel(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root =
        crate::test_support::temp_test_path("flowy-panel-artifacts-notify");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let notifies = Arc::new(AtomicUsize::new(0));
    let notifies_ref = Arc::clone(&notifies);
    let _sub = cx.update(|_, cx| {
        cx.observe(&panel, move |_, _| {
            notifies_ref.fetch_add(1, Ordering::SeqCst);
        })
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.agent.select_session(&sid).expect("select session");
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::Artifact {
                        artifact_id: "art-empty-ws".into(),
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.toggle_deliverables(cx);
        assert!(panel.drawer.read(cx).drawer_open);
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .visible_workspace_deliverables(cx)
                .len(),
            0
        );
    });
    cx.run_until_parked();
    notifies.store(0, Ordering::SeqCst);

    let item = crate::library::LibraryItem {
        id: "art-empty-ws".into(),
        title: "Summary Deck".into(),
        original_name: "summary.pptx".into(),
        description: String::new(),
        category: crate::library::Category::Slides,
        date: String::new(),
        time: String::new(),
        pending: false,
        preview: None,
        size_bytes: Some(2048),
        extension: "pptx".into(),
        media_type: None,
        delivered_at_ms: 0,
        delivered_date: "2026-11-27".into(),
        delivered_time: "10:00".into(),
        source_session_id: String::new(),
        source_title: String::new(),
        source_deleted: false,
        source_unavailable: false,
        favorite: false,
        availability: crate::library::ArtifactAvailability::Available,
        override_used: false,
    };
    panel.update(cx, |panel, cx| {
        panel.set_artifacts(vec![item], cx);
    });
    cx.run_until_parked();
    assert!(
        notifies.load(Ordering::SeqCst) >= 1,
        "set_artifacts with open right drawer must notify StudioPanel even when workspace deliverable paths are empty"
    );
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.feed.read(cx).session_artifacts().len(), 1);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn inspect_request_from_closed_drawer_opens_diagnostics_focuses_warn_span_and_copies_turn_error(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "inspect-request-diagnostics");
    let mut vcx = VisualTestContext::from_window(cx.windows()[0], cx);

    let sid = panel.update(&mut vcx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.open_session(&sid, cx);
        panel.close_drawer(cx);
        assert!(!panel.drawer.read(cx).drawer_open);
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_none(),
            "cached_diagnostics must stay None while drawer and trace modal are closed"
        );
        panel.status = flowy_agent::TurnStatus::Error {
            message: "upstream 401 Authorization: Bearer sk-live-secret-token-1234567890".into(),
        };
        panel.refresh_working(cx);
        sid
    });

    // Emit InspectRequest through the decoupled ChatFeed event channel while
    // the drawer is closed.
    panel.update(&mut vcx, |panel, cx| {
        panel.feed.update(cx, |_, cx| {
            cx.emit(crate::ports::InspectRequest::Diagnostics {
                session_id: Some(sid.clone()),
                sub_view: crate::ports::DiagnosticsSubView::Calls,
                filter: Some(crate::ports::TraceFilter::WarnAndError),
                focus: Some(crate::ports::InspectFocus::TurnError),
            });
        });
    });
    vcx.run_until_parked();

    panel.update(&mut vcx, |panel, cx| {
        {
            let drawer = panel.drawer.read(cx);
            assert!(
                drawer.drawer_open,
                "InspectRequest from ChatFeed must auto-open a closed drawer"
            );
            assert_eq!(
                *drawer.drawer_deck.active(),
                crate::drawer::DrawerTabId::Diagnostics
            );
            assert_eq!(
                drawer.diagnostics_drawer.sub_view,
                crate::ports::DiagnosticsSubView::Calls
            );
        }
        assert_eq!(panel.trace_filter, crate::ports::TraceFilter::WarnAndError);
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_some(),
            "cached_diagnostics must populate on demand when Diagnostics opens"
        );

        panel.copy_active_turn_error(cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert!(
            !copied.contains("sk-live-secret-token-1234567890"),
            "copy_active_turn_error must redact secrets before writing clipboard: {copied}"
        );
        assert!(
            copied.contains("[REDACTED]"),
            "copy_active_turn_error should preserve [REDACTED] marker: {copied}"
        );

        panel.close_drawer(cx);
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_none(),
            "closing the drawer must release cached_diagnostics back to None"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn conversation_automations_trigger_dot_priority_popover_cancel_and_open_helper(
    cx: &mut TestAppContext,
) {
    use flowy_automation::schedule::{
        CalendarFrequency, CalendarRule, TriggerSpec,
    };
    use flowy_automation::{
        Access, Action, Automation, AutomationId, PausedReason, Run, RunId,
        RunStatus,
    };

    let root = crate::test_support::temp_test_path("flowy-studio-auto-topbar");
    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event: &StudioEvent, _| {
            if let StudioEvent::Automation(action) = event {
                sink.borrow_mut().push(action.as_ref().clone());
            }
        })
        .detach();
    });

    let make_auto = |title: &str, paused_reason: Option<PausedReason>| {
        let enabled = paused_reason.is_none();
        Automation {
            id: AutomationId::generate(),
            conversation_id: "conv-1".to_owned(),
            title: title.to_owned(),
            action: Action::AgentTask {
                prompt: "check".to_owned(),
            },
            trigger: TriggerSpec::Calendar(CalendarRule {
                time_zone: "Etc/UTC".parse().unwrap(),
                local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                frequency: CalendarFrequency::Daily,
            }),
            access: Access::Read,
            enabled,
            paused_reason,
            grant: None,
            next_run_at_ms: None,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            context_scope_json: None,
        }
    };
    let make_run = |auto_id: AutomationId, status: RunStatus| Run {
        id: RunId::generate(),
        automation_id: auto_id,
        status,
        work_id: None,
        created_at_ms: 2_000,
        started_at_ms: Some(2_000),
        finished_at_ms: (status != RunStatus::Running).then_some(3_000),
        error: None,
        output: None,
        delivered_at_ms: None,
    };

    // Mount Chat surface with a healthy automation -> trigger shown, NO status dot.
    let healthy = make_auto("Healthy", None);
    let healthy_run = make_run(healthy.id, RunStatus::Succeeded);
    panel.update(vcx, |panel, cx| {
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.set_conversation_automations(
            vec![crate::ConversationAutomation {
                automation: healthy.clone(),
                last_run: Some(healthy_run),
            }],
            cx,
        );
    });
    vcx.refresh().expect("draw healthy trigger");
    assert!(
        vcx.debug_bounds("conversation-automations-trigger")
            .is_some()
    );
    assert!(
        vcx.debug_bounds("conversation-automations-status-dot")
            .is_none(),
        "healthy automation must not light up a status dot"
    );

    // Add a running automation alongside an unconfirmed and failed one ->
    // trigger shows 1 status dot AND opening popover exposes Cancel button.
    let failed = make_auto("Failed", None);
    let unconfirmed = make_auto("Pending", Some(PausedReason::Unconfirmed));
    let unconfirmed_id = unconfirmed.id;
    let running_auto = make_auto("Running", None);
    let running_run = make_run(running_auto.id, RunStatus::Running);
    let running_run_id = running_run.id;
    panel.update(vcx, |panel, cx| {
        panel.set_conversation_automations(
            vec![
                crate::ConversationAutomation {
                    automation: failed.clone(),
                    last_run: Some(make_run(failed.id, RunStatus::Failed)),
                },
                crate::ConversationAutomation {
                    automation: unconfirmed,
                    last_run: None,
                },
                crate::ConversationAutomation {
                    automation: running_auto,
                    last_run: Some(running_run),
                },
            ],
            cx,
        );
        // Hostile checks: unknown task ID or non-Chat surface must NOT open popover.
        panel.open_automations_popover(Some(AutomationId::generate()), cx);
        assert_eq!(
            panel.popover,
            ActivePopover::None,
            "unknown AutomationId must not open conversation automations popover"
        );
        panel.set_surface(StudioSurface::Home, cx);
        panel.open_automations_popover(Some(unconfirmed_id), cx);
        assert_eq!(
            panel.popover,
            ActivePopover::None,
            "non-Chat surface must not open conversation automations popover"
        );
        panel.set_surface(StudioSurface::Chat, cx);
        panel.open_automations_popover(Some(unconfirmed_id), cx);
        assert_eq!(panel.popover, ActivePopover::Automations);
    });
    vcx.refresh().expect("draw running popover");
    assert!(
        vcx.debug_bounds("conversation-automations-status-dot")
            .is_some(),
        "running/unconfirmed/failed automations must show status dot"
    );
    let popover_bounds = vcx
        .debug_bounds("conversation-automations-popover")
        .expect("popover container must render");
    let row_bounds: Vec<_> = [
        "conversation-automation-row-0",
        "conversation-automation-row-1",
        "conversation-automation-row-2",
    ]
    .into_iter()
    .map(|selector| {
        vcx.debug_bounds(selector)
            .expect("each popover automation row must render distinctly")
    })
    .collect();
    for bounds in &row_bounds {
        assert!(bounds.size.height > gpui::px(0.));
        assert!(bounds.size.width <= popover_bounds.size.width);
    }
    assert!(row_bounds[0].origin.y < row_bounds[1].origin.y);
    assert!(row_bounds[1].origin.y < row_bounds[2].origin.y);
    let cancel_bounds = vcx
        .debug_bounds("conversation-automation-cancel")
        .expect("running task in popover must render Cancel button");
    vcx.simulate_click(cancel_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events.borrow().iter().any(|action| matches!(
            action,
            crate::AutomationUiAction::Cancel(id) if *id == running_run_id
        )),
        "clicking popover Cancel must emit AutomationUiAction::Cancel(run_id)"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
