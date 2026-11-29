use super::*;
use flowy_ui as theme;
use gpui::{ListOffset, TestAppContext};

#[gpui::test]
fn durable_artifact_anchor_resolves_the_projected_row_in_long_history(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("source".into()), cx)
    });
    let mut rows = Vec::new();
    for index in 0..500 {
        rows.push(ChatLine::User {
            text: format!("request {index}"),
        });
        rows.push(ChatLine::Assistant {
            text: format!("answer {index}"),
        });
    }
    rows.extend([
        ChatLine::User {
            text: "make report".into(),
        },
        ChatLine::ToolResult {
            text: "write".into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            text: "publish".into(),
            is_error: false,
        },
        ChatLine::Assistant {
            text: "Report ready".into(),
        },
        ChatLine::Artifact {
            artifact_id: "report-id".into(),
        },
    ]);
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("source".into()), ChatHistory { pending_user_rows: 0, rows, status: TurnStatus::Completed, streaming: None }, cx);
        assert!(feed.focus_artifact("report-id", cx));
        let projected = feed.list.logical_scroll_top().item_ix;
        assert!(matches!(&feed.lines[projected], ChatLine::Artifact { artifact_id } if artifact_id == "report-id"));
        assert_eq!(feed.projection.source_rows[projected], 1004);
        assert!(feed.artifact_focus("report-id").is_some());
        assert!(!feed.focus_artifact("absent-id", cx));
    });
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let _subscription = feed.update(cx, |_, cx| {
        cx.subscribe(&feed, move |_, _, event: &ArtifactAction, _| {
            captured.lock().unwrap().push(event.clone());
        })
    });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }
    let focus = cx.read_entity(&feed, |feed, _| {
        feed.artifact_focus("report-id").unwrap()
    });
    cx.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(focus));
    });
    // The row is still a real pointer target: clicking the painted control
    // must dispatch the same action the platform accessibility click did.
    let bounds = cx
        .debug_bounds("chat-artifact-preview")
        .expect("the artifact row paints a named preview control");
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        matches!(events.lock().unwrap().as_slice(), [ArtifactAction::Preview(id)] if id == "report-id")
    );
}

#[gpui::test]
fn folding_a_read_detail_returns_to_its_turn_control(cx: &mut TestAppContext) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("fold".into()), cx)
    });
    let mut rows = vec![
        ChatLine::User {
            text: "request".into(),
        },
        ChatLine::Tool {
            text: "first detail".into(),
        },
        ChatLine::Tool {
            text: "second detail".into(),
        },
        ChatLine::Assistant {
            text: "**answer**".into(),
        },
    ];
    rows.extend((0..100).map(|id| ChatLine::User {
        text: format!("next {id}"),
    }));
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("fold".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows,
                streaming: None,
                status: TurnStatus::Completed,
            },
            cx,
        );
        assert!(!feed.projection.folds[&1].expanded);
        feed.list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // The fold control is a button; clicking the painted row must expand it.
    let fold = cx
        .debug_bounds("chat-turn-fold")
        .expect("the collapsed turn paints its fold control");
    cx.simulate_click(fold.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    feed.update(cx, |feed, cx| {
        assert!(feed.projection.folds[&1].expanded);
        let detail_id = feed.row_ids[2];
        feed.toggle_detail(detail_id, cx);
        assert!(feed.expanded_rows.contains(&detail_id));
        feed.list.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(7.),
        });
        feed.set_turn_expanded(1, false, cx);
        let top = feed.list.logical_scroll_top();
        assert_eq!(top.item_ix, 1);
        assert_eq!(top.offset_in_item, px(0.));
        assert!(!feed.row_focus.contains_key(&detail_id));
        assert!(!feed.expanded_rows.contains(&detail_id));
    });
}

#[gpui::test]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "GPUI test harness passes &mut TestAppContext"
)]
fn working_indicator_keeps_and_clears_the_error_state(cx: &mut TestAppContext) {
    let indicator = cx.update(|cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        cx.new(|cx| WorkingIndicator::new(ui, cx))
    });
    cx.update(|cx| {
        indicator.update(cx, |working, cx| {
            working.set_label("boom".into(), true, true, cx);
        });
    });
    cx.read_entity(&indicator, |working, _| {
        assert!(working.visible);
        assert!(working.error);
        assert_eq!(working.label, "boom");
    });
    cx.update(|cx| {
        indicator.update(cx, |working, cx| {
            working.set_label("working".into(), true, false, cx);
            working.set_retry(true, "Retry delivery".into(), cx);
        });
    });
    cx.read_entity(&indicator, |working, _| {
        assert!(working.visible);
        assert!(!working.error);
        assert_eq!(working.label, "working");
        assert!(working.retry);
        assert_eq!(working.retry_label, "Retry delivery");
    });
}

#[gpui::test]
fn thousand_rows_are_lazy_and_session_scroll_is_restored(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let rows = (0..1_000)
            .map(|i| ChatLine::Assistant {
                text: format!("Message {i}"),
            })
            .collect();
        let mut feed = ChatFeed::new(
            ui,
            I18n::embedded("Flowy"),
            Some("first".into()),
            cx,
        );
        feed.sync_rows(Some("first".into()), rows, cx);
        feed
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&feed, |feed, _| {
        assert!(
            feed.rendered > 0 && feed.rendered < 100,
            "rendered {} rows",
            feed.rendered
        );
    });
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.list.scroll_to(ListOffset {
                item_ix: 450,
                offset_in_item: px(3.),
            });
            let first = feed.lines.clone();
            feed.sync_rows(
                Some("second".into()),
                vec![ChatLine::User {
                    text: "other".into(),
                }],
                cx,
            );
            feed.sync_rows(Some("first".into()), first, cx);
            assert_eq!(feed.list.logical_scroll_top().item_ix, 450);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(3.));
        });
    });
    let focus = cx
        .read_entity(&feed, |feed, _| feed.row_focus[&feed.row_ids[0]].clone());
    cx.update(|window, cx| {
        focus.focus(window, cx);
        feed.update(cx, |feed, _| {
            feed.rendered_rows.clear();
        });
        window.draw(cx).clear(cx);
    });
    cx.read_entity(&feed, |feed, _| {
        assert!(
            feed.rendered_rows.contains(&feed.row_ids[0]),
            "a focused row stays rendered outside the viewport"
        );
        assert!(feed.rendered_rows.len() < 100);
    });
}

#[gpui::test]
fn streaming_multiline_prepend_and_presentation_changes_keep_row_identity(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed = ChatFeed::new(
            ui,
            I18n::embedded("Flowy"),
            Some("first".into()),
            cx,
        );
        feed.sync_rows(
            Some("first".into()),
            vec![
                ChatLine::User {
                    text: "Question".into(),
                },
                ChatLine::Assistant {
                    text: "Answer".into(),
                },
                ChatLine::ToolCall {
                    name: "read".into(),
                    target: "file.rs".into(),
                    call_id: "call-1".into(),
                    running: true,
                },
            ]
            .into_iter()
            .chain((0..100).map(|i| ChatLine::Assistant {
                text: format!("History row {i}"),
            }))
            .collect(),
            cx,
        );
        feed
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // Use a scrollable history and explicitly reveal the streamed row;
    // a bottom-aligned list shorter than its viewport has no logical top row.
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let original_ids = cx.read_entity(&feed, |feed, _| feed.row_ids.clone());
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(3.),
            });
            let mut rows = feed.lines.clone();
            rows[1] = ChatLine::Assistant {
                text: format!(
                    "First line\nSecond line\n{}",
                    "streamed words ".repeat(220)
                ),
            };
            rows[2] = ChatLine::ToolCall {
                name: "read".into(),
                target: "file.rs".into(),
                call_id: "call-1".into(),
                running: false,
            };
            feed.sync_rows(Some("first".into()), rows, cx);
            assert_eq!(feed.row_ids, original_ids);
            assert_eq!(feed.list.logical_scroll_top().item_ix, 1);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(3.));
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&feed, |feed, _| {
        // GPUI's TestTextSystem deliberately reports one visual line for
        // all text. Native wrapping height is covered by the platform
        // visual matrix; here we verify the row remains measured and its
        // identity/scroll anchor survive streaming updates.
        assert!(feed.list.bounds_for_item(1).is_some());
    });
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(3.),
            });
            let mut rows = feed.lines.clone();
            rows.insert(
                0,
                ChatLine::Status {
                    text: "Earlier history".into(),
                },
            );
            feed.sync_rows(Some("first".into()), rows, cx);
            assert_eq!(&feed.row_ids[1..], original_ids.as_slice());
            assert_eq!(feed.list.logical_scroll_top().item_ix, 2);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(3.));
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(flowy_i18n::Locale::Ar);
            feed.sync_i18n(i18n, cx);
            feed.theme = ResolvedTheme::resolve(
                theme::ThemeOptions {
                    mode: theme::ThemeMode::Dark,
                    ..theme::ThemeOptions::default()
                },
                false,
            );
            feed.list.remeasure_items(0..feed.lines.len());
            assert_eq!(&feed.row_ids[1..], original_ids.as_slice());
            assert_eq!(feed.list.logical_scroll_top().item_ix, 2);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(3.));
        });
    });
}

#[gpui::test]
fn streaming_markdown_transition_keeps_row_identity_and_scroll_anchor(
    cx: &mut TestAppContext,
) {
    let mut base_rows: Vec<ChatLine> = (0..60)
        .map(|i| ChatLine::Assistant {
            text: format!("Earlier reply {i}"),
        })
        .collect();
    base_rows.push(ChatLine::User {
        text: "Build a launch page".into(),
    });
    base_rows.push(ChatLine::Assistant {
        text: "**Working** on it\n```html\n<main>draft".into(),
    });

    let initial_rows = base_rows.clone();
    let tail_ix = initial_rows.len() - 1;
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed = ChatFeed::new(
            ui,
            I18n::embedded("Flowy"),
            Some("stream-md".into()),
            cx,
        );
        feed.sync_history(
            Some("stream-md".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: initial_rows,
                streaming: Some(tail_ix),
                status: TurnStatus::Running,
            },
            cx,
        );
        feed
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // User scrolls up away from the streaming tail to read earlier history.
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.list.scroll_to(ListOffset {
                item_ix: 12,
                offset_in_item: px(4.),
            });
            cx.notify();
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let streaming_ids = cx.read_entity(&feed, |feed, _| feed.row_ids.clone());
    assert!(
        cx.read_entity(&feed, |feed, _| feed.projection.streaming.is_some()),
        "tail row should be projected as streaming"
    );

    // Stream finishes and closes the code fence: row identity and scrolled-away
    // anchor must remain untouched when transitioning from render_streaming
    // to full markdown::render.
    let mut finished_rows = base_rows;
    *finished_rows.last_mut().unwrap() = ChatLine::Assistant {
        text: "**Done** building\n```html\n<main>final</main>\n```".into(),
    };
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stream-md".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: finished_rows,
                    streaming: None,
                    status: TurnStatus::Idle,
                },
                cx,
            );
            assert_eq!(feed.row_ids, streaming_ids);
            assert_eq!(feed.list.logical_scroll_top().item_ix, 12);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(4.));
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&feed, |feed, _| {
        assert!(feed.projection.streaming.is_none());
        assert_eq!(feed.list.logical_scroll_top().item_ix, 12);
        assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(4.));
    });
}

#[gpui::test]
fn verification_card_renders_four_codes_hides_default_save_and_requires_checkbox(
    cx: &mut TestAppContext,
) {
    use std::sync::{Arc, Mutex};

    let i18n = I18n::embedded("Flowy");
    let events = Arc::new(Mutex::new(Vec::new()));
    let issues = vec![
        flowy_agent::VerificationIssue {
            code: "ANCHOR_MISSING".into(),
            field: "S0-title".into(),
        },
        flowy_agent::VerificationIssue {
            code: "ANCHOR_DUPLICATE".into(),
            field: "S0-body".into(),
        },
        flowy_agent::VerificationIssue {
            code: "ANCHOR_INVALID".into(),
            field: "S0-extra".into(),
        },
        flowy_agent::VerificationIssue {
            code: "VALUE_MISMATCH".into(),
            field: "S1-body".into(),
        },
    ];
    let sample_issues = issues.clone();
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed =
            ChatFeed::new(ui, i18n.clone(), Some("verify".into()), cx);
        feed.sync_rows(
            Some("verify".into()),
            vec![ChatLine::Verification {
                report_id: "report-42".into(),
                artifact_path: "outputs/sub/deck.pptx".into(),
                artifact_hash: "a1b2c3d4e5f60000".into(),
                ok: false,
                issues: sample_issues,
                semantic_hint: Some("标题与正文一致".into()),
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some("w-child-42".into()),
            }],
            cx,
        );
        feed
    });
    let sink = Arc::clone(&events);
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&feed, move |_, action: &ArtifactAction, _| {
            sink.lock().unwrap().push(action.clone());
        })
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // Verify distinct localized copy across both zh-CN and en.
    cx.read_entity(&feed, |feed, _| {
        let zh = feed.format_verification_issues(&issues);
        let unique_zh: std::collections::HashSet<&String> = zh.iter().collect();
        assert_eq!(unique_zh.len(), 4);
        assert!(zh[0].contains(&i18n.t("verify.anchor_missing")));
        assert!(zh[3].contains(&i18n.t("verify.value_mismatch")));
    });
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            let mut en = I18n::embedded("Flowy");
            en.set_locale(flowy_i18n::Locale::En);
            feed.sync_i18n(en, cx);
            let formatted = feed.format_verification_issues(&issues);
            let unique_en: std::collections::HashSet<&String> =
                formatted.iter().collect();
            assert_eq!(unique_en.len(), 4);
        });
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("chat-verification-card").is_some(),
        "verification card must render"
    );
    assert!(
        cx.debug_bounds("chat-artifact-save-as").is_none(),
        "failed verification card must never render ordinary save/deliver button"
    );

    // Clicking submit before checking the override box does nothing.
    let submit = cx
        .debug_bounds("chat-verify-override-submit")
        .expect("override submit control rendered");
    cx.simulate_click(submit.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(events.lock().unwrap().len(), 0);

    // Checking the override box unlocks the explicit override action.
    let check = cx
        .debug_bounds("chat-verify-override-check")
        .expect("override checkbox rendered");
    cx.simulate_click(check.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let submit = cx
        .debug_bounds("chat-verify-override-submit")
        .expect("override submit control rendered");
    cx.simulate_click(submit.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(matches!(
        events.lock().unwrap().as_slice(),
        [ArtifactAction::OverrideDeliver {
            session_id,
            report_id,
            artifact_path,
        }] if session_id.as_deref() == Some("w-child-42")
            && report_id == "report-42"
            && artifact_path == "outputs/sub/deck.pptx"
    ));
}

#[test]
fn latest_deliverables_includes_verified_and_overridden_but_excludes_failed() {
    let failed_only = vec![
        ChatLine::User {
            text: "build deck".into(),
        },
        ChatLine::Verification {
            report_id: "r1".into(),
            artifact_path: "outputs/bad.pptx".into(),
            artifact_hash: "aaaa".into(),
            ok: false,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    assert!(collect_latest_deliverables(&failed_only).is_none());

    let verified_and_overridden = vec![
        ChatLine::User {
            text: "build decks".into(),
        },
        ChatLine::Verification {
            report_id: "r2".into(),
            artifact_path: "outputs/ok.pptx".into(),
            artifact_hash: "bbbb".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "r3".into(),
            artifact_path: "outputs/override.docx".into(),
            artifact_hash: "cccc".into(),
            ok: false,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: true,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Artifact {
            artifact_id: "a1".into(),
        },
    ];
    let found = collect_latest_deliverables(&verified_and_overridden)
        .expect("verified and overridden deliverables must surface");
    let paths: Vec<&str> = found.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["outputs/ok.pptx", "outputs/override.docx"]);
}

#[gpui::test]
fn collapsed_passed_verification_card_still_shows_l3_semantic_hint(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let (_feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed =
            ChatFeed::new(ui, i18n.clone(), Some("verify-l3".into()), cx);
        feed.sync_rows(
            Some("verify-l3".into()),
            vec![ChatLine::Verification {
                report_id: "report-l3".into(),
                artifact_path: "outputs/sub/east.pptx".into(),
                artifact_hash: "1122334455667788".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: Some("第1页写成华南区".into()),
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            }],
            cx,
        );
        feed
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("chat-verify-semantic-hint").is_some(),
        "L3 semantic hint must remain visible on collapsed passed cards"
    );
}

#[gpui::test]
fn trailing_stopped_row_suppressed_only_when_handoff_manifest_present(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let stopped_history = || ChatHistory {
        pending_user_rows: 0,
        rows: vec![
            ChatLine::User {
                text: "stop me".into(),
            },
            ChatLine::Status {
                text: "chat.status_stopped".into(),
            },
        ],
        status: TurnStatus::Stopped,
        streaming: None,
    };
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, i18n.clone(), Some("s-stop".into()), cx)
    });

    // Without a stop-handoff manifest, the stopped status row stays visible
    // so fast cancels and restored sessions never look silent.
    feed.update(cx, |feed, cx| {
        feed.set_suppress_trailing_stopped(false);
        feed.sync_history(Some("s-stop".into()), stopped_history(), cx);
        assert_eq!(feed.lines.len(), 2);
    });

    // When a detailed stop-handoff card is visible right below the feed,
    // projection omits the duplicate trailing row completely (zero empty row).
    feed.update(cx, |feed, cx| {
        feed.set_suppress_trailing_stopped(true);
        feed.sync_history(Some("s-stop".into()), stopped_history(), cx);
        assert_eq!(feed.lines.len(), 1);
        assert!(matches!(feed.lines[0], ChatLine::User { .. }));
    });

    // Once a follow-up turn starts, historical stopped status stays in transcript.
    feed.update(cx, |feed, cx| {
        let mut next = stopped_history();
        next.rows.push(ChatLine::User {
            text: "continue".into(),
        });
        next.status = TurnStatus::Running;
        feed.set_suppress_trailing_stopped(true);
        feed.sync_history(Some("s-stop".into()), next, cx);
        assert_eq!(feed.lines.len(), 3);
        assert!(matches!(
            &feed.lines[1],
            ChatLine::Status { text } if text == "chat.status_stopped"
        ));
    });
}

#[test]
fn collect_latest_deliverables_hides_pass_overturned_by_later_failure() {
    let lines = vec![
        ChatLine::User {
            text: "Build report".into(),
        },
        ChatLine::FileChange {
            path: r"C:\项目\报告.md".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 10,
            removed: 0,
            binary: false,
        },
        ChatLine::Verification {
            report_id: "rep-1".into(),
            artifact_path: r"C:\项目\报告.md".into(),
            artifact_hash: "h1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-2".into(),
            artifact_path: r"C:\项目\报告.md".into(),
            artifact_hash: "h2".into(),
            ok: false,
            issues: vec![flowy_agent::VerificationIssue {
                code: "BROKEN".into(),
                field: "body".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    assert!(
        collect_latest_deliverables(&lines).is_none(),
        "earlier pass overturned by later failure must never enter deliverables drawer"
    );
}

#[test]
fn collect_latest_deliverables_surfaces_fail_then_pass_and_override_once() {
    let fail_then_pass = vec![
        ChatLine::User {
            text: "Build report".into(),
        },
        ChatLine::Verification {
            report_id: "rep-1".into(),
            artifact_path: r"C:\Work\summary.docx".into(),
            artifact_hash: "h1".into(),
            ok: false,
            issues: vec![flowy_agent::VerificationIssue {
                code: "EMPTY".into(),
                field: "doc".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-2".into(),
            artifact_path: r"C:\Work\summary.docx".into(),
            artifact_hash: "h2".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    let entries = collect_latest_deliverables(&fail_then_pass)
        .expect("fail then pass settles to deliverable");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, r"C:\Work\summary.docx");

    let pass_fail_override = vec![
        ChatLine::User {
            text: "Build report".into(),
        },
        ChatLine::Verification {
            report_id: "rep-1".into(),
            artifact_path: r"C:\Work\summary.docx".into(),
            artifact_hash: "h1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-2".into(),
            artifact_path: r"C:\Work\summary.docx".into(),
            artifact_hash: "h2".into(),
            ok: false,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-3".into(),
            artifact_path: r"\\?\C:\Work\summary.docx".into(),
            artifact_hash: "h2".into(),
            ok: false,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: true,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    let overridden = collect_latest_deliverables(&pass_fail_override)
        .expect("explicit override settles deliverable once");
    assert_eq!(overridden.len(), 1);
}

#[test]
fn collect_latest_deliverables_isolates_latest_turn_from_earlier_anchored_cards()
 {
    let lines = vec![
        ChatLine::User {
            text: "deliver alpha".into(),
        },
        ChatLine::Verification {
            report_id: "rep-a".into(),
            artifact_path: r"C:\Work\alpha.pptx".into(),
            artifact_hash: "ha".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: Some("w-1".into()),
        },
        ChatLine::User {
            text: "deliver beta".into(),
        },
        ChatLine::Verification {
            report_id: "rep-b".into(),
            artifact_path: r"C:\Work\beta.pptx".into(),
            artifact_hash: "hb".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: Some("w-2".into()),
        },
    ];
    let entries = collect_latest_deliverables(&lines)
        .expect("latest turn with deliverables surfaces only beta");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, r"C:\Work\beta.pptx");
}

#[gpui::test]
fn dot_bubbles_omit_legacy_header_and_restrict_actions_to_final_reply(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let mid_turn_rows = vec![
        ChatLine::User {
            text: "帮我汇总深圳天气".into(),
        },
        ChatLine::Assistant {
            text: "我先核对天气源再整理结果。".into(),
        },
        ChatLine::Reasoning {
            text: "Inspecting local weather adapter".into(),
            duration_secs: 1,
            live: false,
        },
        ChatLine::Assistant {
            text: "中间补充：继续检索详情。".into(),
        },
        ChatLine::ToolCall {
            name: "read".into(),
            target: "weather.json".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: "ok".into(),
            is_error: false,
        },
    ];
    let mut completed_rows = mid_turn_rows.clone();
    completed_rows.push(ChatLine::Assistant {
        text: "## 深圳天气结论\n今天晴朗，气温 24°C。".into(),
    });

    for dark in [false, true] {
        let options = theme::ThemeOptions {
            mode: if dark {
                theme::ThemeMode::Dark
            } else {
                theme::ThemeMode::Light
            },
            ..Default::default()
        };
        let (feed, cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(options, dark, cx);
            let mut feed =
                ChatFeed::new(ui, i18n.clone(), Some("dot-bubbles".into()), cx);
            feed.sync_history(
                Some("dot-bubbles".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: mid_turn_rows.clone(),
                    streaming: None,
                    status: TurnStatus::Running,
                },
                cx,
            );
            feed
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // Mid-turn ack + collapsed process fold never mount a copy button.
        assert!(cx.debug_bounds("chat-user-bubble").is_some());
        assert!(cx.debug_bounds("chat-ack-bubble").is_some());
        assert!(cx.debug_bounds("chat-final-bubble").is_none());
        assert!(cx.debug_bounds("chat-copy-reply").is_none());

        // Expand process_rows mid-turn: still no card chrome or action bar on ack/process.
        feed.update(cx, |feed, cx| {
            let fold_key = feed
                .projection
                .folds
                .values()
                .next()
                .expect("process fold present")
                .key;
            feed.set_turn_expanded(fold_key, true, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("chat-ack-bubble").is_some());
        assert!(cx.debug_bounds("chat-final-bubble").is_none());
        assert!(cx.debug_bounds("chat-copy-reply").is_none());

        // Once final Assistant settles, both Dot bubbles and final action slot render cleanly.
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("dot-bubbles".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: completed_rows.clone(),
                    streaming: None,
                    status: TurnStatus::Completed,
                },
                cx,
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let user_b = cx
            .debug_bounds("chat-user-bubble")
            .expect("user pill rendered");
        let ack_b = cx
            .debug_bounds("chat-ack-bubble")
            .expect("ack bubble rendered");
        let final_b = cx
            .debug_bounds("chat-final-bubble")
            .expect("final assistant bubble rendered");
        let copy_b = cx
            .debug_bounds("chat-copy-reply")
            .expect("final reply action button rendered");
        assert!(
            user_b.origin.x > ack_b.origin.x,
            "user pill aligns right of assistant bubbles (dark={dark})"
        );
        assert!(
            ack_b.bottom() < final_b.origin.y,
            "ack bubble precedes final bubble (dark={dark})"
        );
        assert!(
            copy_b.origin.y >= final_b.bottom(),
            "action button renders beneath final bubble (dark={dark})"
        );
        assert!(
            cx.debug_bounds("chat-quote-reply").is_some(),
            "final reply exposes quote action (dark={dark})"
        );
        assert!(
            cx.debug_bounds("chat-user-action-bar").is_some(),
            "user bubble mounts hover action bar (dark={dark})"
        );
        assert!(
            cx.debug_bounds("chat-user-quote").is_some(),
            "user bubble exposes quote action (dark={dark})"
        );
        assert!(
            cx.debug_bounds("chat-user-copy").is_some(),
            "user bubble exposes copy action (dark={dark})"
        );
    }
}

#[gpui::test]
fn hover_bar_keeps_fixed_height_and_emits_quote_for_user_and_final_assistant(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed =
            ChatFeed::new(ui, i18n.clone(), Some("quote".into()), cx);
        feed.sync_history(
            Some("quote".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: vec![
                    ChatLine::User {
                        text:
                            "> \u{275d} Flowy: 上一条结论\n\n请基于上文继续核对"
                                .into(),
                    },
                    ChatLine::Assistant {
                        text: "先检查环境配置。".into(),
                    },
                    ChatLine::ToolCall {
                        name: "read".into(),
                        target: "config.toml".into(),
                        call_id: "q1".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        text: "ok".into(),
                        is_error: false,
                    },
                    ChatLine::Assistant {
                        text: "已完成最新汇总结论。".into(),
                    },
                ],
                streaming: None,
                status: TurnStatus::Completed,
            },
            cx,
        );
        feed
    });
    let sink = events.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&feed, move |_, event: &QuoteMessage, _| {
            sink.lock().unwrap().push(event.clone());
        })
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // User bubble parses the embedded prefix into its preview strip without jittering row height.
    assert!(cx.debug_bounds("chat-user-quote-preview").is_some());
    let user_bar_before = cx
        .debug_bounds("chat-user-action-bar")
        .expect("user bar slot rendered");
    let final_bar_before = cx
        .debug_bounds("chat-final-action-bar")
        .expect("final bar slot rendered");
    let final_bubble = cx
        .debug_bounds("chat-final-bubble")
        .expect("final bubble rendered");

    // Moving pointer onto the final bubble preserves exact fixed bar height and emits Quote on click.
    cx.simulate_mouse_move(
        final_bubble.center(),
        None,
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let final_bar_hovered = cx
        .debug_bounds("chat-final-action-bar")
        .expect("final bar still rendered on hover");
    assert_eq!(
        final_bar_before.size.height, final_bar_hovered.size.height,
        "hover must not change virtual row action slot height"
    );
    assert_eq!(
        user_bar_before.size.height, final_bar_before.size.height,
        "user and assistant action slots share compact height"
    );

    let assistant_quote_btn = cx
        .debug_bounds("chat-quote-reply")
        .expect("assistant quote button rendered");
    cx.simulate_click(assistant_quote_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();

    // Quoting the User bubble strips its stored `> ❝` header so nested quotes never stack.
    let user_quote_btn = cx
        .debug_bounds("chat-user-quote")
        .expect("user quote button rendered");
    cx.simulate_click(user_quote_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();

    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[
            QuoteMessage {
                role: crate::composer::QuoteRole::Assistant,
                text: "已完成最新汇总结论。".into(),
            },
            QuoteMessage {
                role: crate::composer::QuoteRole::User,
                text: "请基于上文继续核对".into(),
            },
        ]
    );
}

#[gpui::test]
fn dot_bubbles_bound_wide_content_inside_narrow_viewport(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed =
            ChatFeed::new(ui, i18n.clone(), Some("narrow".into()), cx);
        feed.sync_history(
            Some("narrow".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: vec![
                    ChatLine::User {
                        text: format!(
                            "> \u{275d} Flowy: {}\n\n请总结一下这个长表格与多列宽数据的输出效果",
                            "超级长的中文单行引用摘要预览文本不应该撑破窄窗口圆角用户气泡宽度"
                                .repeat(2)
                        ),
                    },
                    ChatLine::Assistant {
                        text: "好的".into(),
                    },
                    ChatLine::ToolCall {
                        name: "read".into(),
                        target: "report.md".into(),
                        call_id: "n1".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        text: "ok".into(),
                        is_error: false,
                    },
                    ChatLine::Assistant {
                        text: "| ColumnOneVeryWideHeader | ColumnTwoVeryWideHeader | ColumnThreeVeryWideHeader | ColumnFourVeryWideHeader |\n| --- | --- | --- | --- |\n| value_one_unbroken_token_1234567890 | value_two_unbroken_token_1234567890 | value_three_unbroken_token_1234567890 | value_four_unbroken_token_1234567890 |"
                            .into(),
                    },
                ],
                streaming: None,
                status: TurnStatus::Completed,
            },
            cx,
        );
        feed
    });
    cx.simulate_resize(gpui::size(px(360.), px(640.)));
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let user_b = cx
        .debug_bounds("chat-user-bubble")
        .expect("user bubble rendered in narrow viewport");
    let ack_b = cx
        .debug_bounds("chat-ack-bubble")
        .expect("short ack bubble rendered in narrow viewport");
    let final_b = cx
        .debug_bounds("chat-final-bubble")
        .expect("wide final bubble rendered in narrow viewport");

    assert!(
        user_b.size.width <= px(360.),
        "user bubble with long quote must stay within 360px viewport: {:?}",
        user_b.size.width
    );
    assert!(
        ack_b.size.width < px(200.),
        "short ack bubble must stay compact instead of stretching full width: {:?}",
        ack_b.size.width
    );
    assert!(
        final_b.size.width <= px(360.),
        "wide markdown final bubble must stay bounded within 360px viewport: {:?}",
        final_b.size.width
    );
    let _ = feed;
}

#[test]
fn contextual_action_label_distinguishes_bubbles_with_utf8_snippets() {
    let first = ChatFeed::contextual_action_label(
        "引用回复".into(),
        "## 深圳今日天气摘要：多云间晴，气温 20°C – 26°C，微风舒适",
    );
    let second = ChatFeed::contextual_action_label(
        "引用回复".into(),
        "明天深圳仍以多云为主，早晚微凉建议备外套",
    );
    assert_ne!(first, second);
    assert!(first.starts_with("引用回复 \u{00b7} ## 深圳今日天气摘要"));
    assert!(first.ends_with('\u{2026}'));
    assert_eq!(
        ChatFeed::contextual_action_label("引用回复".into(), "   "),
        "引用回复"
    );
}

#[test]
fn collect_latest_deliverables_keeps_valid_deliverable_across_followup() {
    let lines = vec![
        ChatLine::User {
            text: "Build deck".into(),
        },
        ChatLine::FileChanges {
            files: vec![flowy_agent::FileEntry {
                path: r"C:\Work\deck.pptx".into(),
                change: flowy_agent::FileChangeKind::Add,
                added: 0,
                removed: 0,
                binary: true,
            }],
        },
        ChatLine::Verification {
            report_id: "rep-1".into(),
            artifact_path: r"C:\Work\deck.pptx".into(),
            artifact_hash: "h1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::User {
            text: "thanks, what next?".into(),
        },
        ChatLine::Assistant {
            text: "You can share the deck.".into(),
        },
    ];
    let entries = collect_latest_deliverables(&lines)
        .expect("plain follow-up keeps Turn 1 deliverable");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, r"C:\Work\deck.pptx");
}

#[test]
fn collect_latest_deliverables_hides_across_turns_when_later_turn_fails_variant_path()
 {
    let lines = vec![
        ChatLine::User {
            text: "Turn 1".into(),
        },
        ChatLine::FileChanges {
            files: vec![flowy_agent::FileEntry {
                path: r"C:\Work\Alpha.md".into(),
                change: flowy_agent::FileChangeKind::Add,
                added: 12,
                removed: 0,
                binary: false,
            }],
        },
        ChatLine::Verification {
            report_id: "rep-1".into(),
            artifact_path: r"C:\Work\Alpha.md".into(),
            artifact_hash: "h1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::User {
            text: "Turn 2 revise".into(),
        },
        ChatLine::Verification {
            report_id: "rep-2".into(),
            artifact_path: r"\\?\c:/work/./alpha.md".into(),
            artifact_hash: "h2".into(),
            ok: false,
            issues: vec![flowy_agent::VerificationIssue {
                code: "BROKEN".into(),
                field: "body".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    assert!(
        collect_latest_deliverables(&lines).is_none(),
        "Turn 2 failure on variant path must hide Turn 1 deliverable"
    );
}

#[test]
fn collect_latest_deliverables_keeps_independent_b_and_recovers_a_after_reverify()
 {
    let mut lines = vec![
        ChatLine::User {
            text: "Turn 1".into(),
        },
        ChatLine::FileChanges {
            files: vec![
                flowy_agent::FileEntry {
                    path: r"C:\Work\a.md".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 5,
                    removed: 0,
                    binary: false,
                },
                flowy_agent::FileEntry {
                    path: r"C:\Work\b.md".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 8,
                    removed: 0,
                    binary: false,
                },
            ],
        },
        ChatLine::Verification {
            report_id: "rep-1a".into(),
            artifact_path: r"C:\Work\a.md".into(),
            artifact_hash: "ha1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-1b".into(),
            artifact_path: r"C:\Work\b.md".into(),
            artifact_hash: "hb1".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::User {
            text: "Turn 2".into(),
        },
        ChatLine::Verification {
            report_id: "rep-2a".into(),
            artifact_path: "c:/work/A.MD".into(),
            artifact_hash: "ha2".into(),
            ok: false,
            issues: vec![flowy_agent::VerificationIssue {
                code: "BROKEN".into(),
                field: "body".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];

    let only_b = collect_latest_deliverables(&lines)
        .expect("independent B remains deliverable when only A fails");
    assert_eq!(only_b.len(), 1);
    assert_eq!(only_b[0].path, r"C:\Work\b.md");

    lines.push(ChatLine::User {
        text: "Turn 3".into(),
    });
    lines.push(ChatLine::Verification {
        report_id: "rep-3a".into(),
        artifact_path: r"C:\Work\a.md".into(),
        artifact_hash: "ha3".into(),
        ok: false,
        issues: Vec::new(),
        semantic_hint: None,
        override_used: true,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    });
    let recovered = collect_latest_deliverables(&lines)
        .expect("override in Turn 3 restores A");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].path, r"C:\Work\a.md");
}

#[gpui::test]
fn feed_caches_settlement_across_session_switch_and_gates_verification_quick_open(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let s1_history = ChatHistory {
        pending_user_rows: 0,
        rows: vec![
            ChatLine::User {
                text: "Turn 1".into(),
            },
            ChatLine::Verification {
                report_id: "r-ok".into(),
                artifact_path: r"C:\Work\report.md".into(),
                artifact_hash: "h1".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
            ChatLine::User {
                text: "Turn 2".into(),
            },
            ChatLine::Verification {
                report_id: "r-fail".into(),
                artifact_path: "c:/work/REPORT.md".into(),
                artifact_hash: "h2".into(),
                ok: false,
                issues: vec![flowy_agent::VerificationIssue {
                    code: "BROKEN".into(),
                    field: "body".into(),
                }],
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        ],
        streaming: None,
        status: TurnStatus::Completed,
    };
    let s2_history = ChatHistory {
        pending_user_rows: 0,
        rows: vec![
            ChatLine::User {
                text: "Clean session".into(),
            },
            ChatLine::Verification {
                report_id: "r-s2".into(),
                artifact_path: r"C:\Work\clean.md".into(),
                artifact_hash: "hc".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        ],
        streaming: None,
        status: TurnStatus::Completed,
    };

    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed = ChatFeed::new(ui, i18n.clone(), Some("s1".into()), cx);
        feed.sync_history(Some("s1".into()), s1_history.clone(), cx);
        feed
    });

    cx.update(|window, cx| window.draw(cx).clear(cx));
    feed.read_with(cx, |feed, _| {
        assert!(feed.is_path_failed(r"C:\Work\report.md"));
        assert_eq!(feed.latest_deliverable_count(), 0);
    });
    assert!(
        cx.debug_bounds("verify-open-deliverables").is_none(),
        "overturned Turn 1 passed card must not offer quick-open deliverables button"
    );

    // Switch to s2 (quick-open button must appear), then back to cached s1
    // (triggers unchanged `stored.lines == lines` and must stay gated).
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("s2".into()), s2_history.clone(), cx);
        assert!(!feed.is_path_failed(r"C:\Work\report.md"));
        assert_eq!(feed.latest_deliverable_count(), 1);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("verify-open-deliverables").is_some(),
        "settled passed card in s2 must render quick-open deliverables button"
    );

    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("s1".into()), s1_history.clone(), cx);
        assert!(
            feed.is_path_failed(r"C:\Work\report.md"),
            "switching back to cached s1 must refresh verification_settlement"
        );
        assert_eq!(feed.latest_deliverable_count(), 0);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("verify-open-deliverables").is_none(),
        "switching back to s1 must keep quick-open button hidden"
    );
}

#[test]
fn line_affects_deliverables_cache_matches_only_deliverable_and_error_rows() {
    assert!(!line_affects_deliverables_cache(&ChatLine::Assistant {
        text: "hi".into(),
    }));
    assert!(!line_affects_deliverables_cache(&ChatLine::Reasoning {
        text: "thinking".into(),
        duration_secs: 1,
        live: true,
    }));
    assert!(!line_affects_deliverables_cache(&ChatLine::ToolCall {
        name: "read_file".into(),
        target: "/tmp/a.md".into(),
        call_id: "c1".into(),
        running: true,
    }));
    assert!(!line_affects_deliverables_cache(&ChatLine::ToolResult {
        text: "ok".into(),
        is_error: false,
    }));
    assert!(!line_affects_deliverables_cache(&ChatLine::Status {
        text: "done".into(),
    }));

    assert!(line_affects_deliverables_cache(&ChatLine::User {
        text: "next".into(),
    }));
    assert!(line_affects_deliverables_cache(&ChatLine::ToolResult {
        text: "failed".into(),
        is_error: true,
    }));
    assert!(line_affects_deliverables_cache(&ChatLine::Artifact {
        artifact_id: "art-1".into(),
    }));
    assert!(line_affects_deliverables_cache(&ChatLine::Verification {
        report_id: "r1".into(),
        artifact_path: "/tmp/a.pptx".into(),
        artifact_hash: "h".into(),
        ok: true,
        issues: Vec::new(),
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    }));
    assert!(line_affects_deliverables_cache(&ChatLine::FileChanges {
        files: Vec::new(),
    }));
}

#[gpui::test]
fn streaming_text_deltas_preserve_deliverable_cache_and_refresh_on_verdict(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, i18n.clone(), Some("s-stream".into()), cx)
    });

    let mut rows = vec![
        ChatLine::User {
            text: "build deck".into(),
        },
        ChatLine::FileChanges {
            files: vec![flowy_agent::FileEntry {
                path: r"C:\Work\deck.pptx".into(),
                change: flowy_agent::FileChangeKind::Add,
                added: 10,
                removed: 0,
                binary: false,
            }],
        },
        ChatLine::User {
            text: "stream commentary".into(),
        },
        ChatLine::Assistant {
            text: "Starting".into(),
        },
    ];

    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("s-stream".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: rows.clone(),
                streaming: Some(3),
                status: TurnStatus::Running,
            },
            cx,
        );
        assert_eq!(feed.all_deliverable_items().map_or(0, |v| v.len()), 1);
        assert!(!feed.has_trace_attention());
    });

    // Pure Assistant text growth bypasses cache rebuild and keeps all cached deliverables.
    if let ChatLine::Assistant { text } = &mut rows[3] {
        text.push_str(" ... more markdown tokens");
    }
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("s-stream".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: rows.clone(),
                streaming: Some(3),
                status: TurnStatus::Running,
            },
            cx,
        );
        assert_eq!(feed.all_deliverable_items().map_or(0, |v| v.len()), 1);
        assert!(!feed.has_trace_attention());
    });

    // Appending a failed verification or tool error marks cache dirty and refreshes immediately.
    rows.push(ChatLine::Verification {
        report_id: "r-fail".into(),
        artifact_path: r"C:\Work\deck.pptx".into(),
        artifact_hash: "h2".into(),
        ok: false,
        issues: vec![flowy_agent::VerificationIssue {
            code: "formula_error".into(),
            field: "Slide 2".into(),
        }],
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    });
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("s-stream".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: rows.clone(),
                streaming: None,
                status: TurnStatus::Completed,
            },
            cx,
        );
        assert!(feed.is_path_failed(r"C:\Work\deck.pptx"));
        assert_eq!(feed.failed_verifications().len(), 1);
        assert!(feed.has_trace_attention());
    });
}

#[gpui::test]
fn stage5_feed_frames_stay_monotonic_and_copy_clean_in_zh_and_en(
    cx: &mut TestAppContext,
) {
    let zh = I18n::embedded("Flowy");
    let mut en = I18n::embedded("Flowy");
    en.set_locale(flowy_i18n::Locale::En);

    // Default user-facing tool results & locale strings in both zh-CN and en
    // must never leak control codes, internal `Worker` role names, or raw keys.
    for (loc, i18n) in [("zh-CN", &zh), ("en", &en)] {
        let choice_label = crate::feed::tool_result_display_label(
            "USER_CHOICE_REQUIRED: awaiting explicit user selection",
            &|k| i18n.t(k),
        );
        assert!(
            !choice_label.contains("USER_CHOICE_REQUIRED")
                && !choice_label.starts_with("chat."),
            "[{loc}] USER_CHOICE_REQUIRED must render localized wait text, got {choice_label:?}"
        );
        let approval_label = crate::feed::tool_result_display_label(
            "TOOL_APPROVAL_REQUIRED: awaiting confirmation",
            &|k| i18n.t(k),
        );
        assert!(
            !approval_label.contains("TOOL_APPROVAL_REQUIRED")
                && !approval_label.starts_with("board."),
            "[{loc}] TOOL_APPROVAL_REQUIRED must render localized approval text, got {approval_label:?}"
        );
        let fallback = i18n.t("chat.bg_task_fallback");
        assert!(
            !fallback.is_empty() && !fallback.starts_with("chat."),
            "[{loc}] chat.bg_task_fallback must be localized, got {fallback:?}"
        );
        assert!(
            !i18n
                .tf("board.section_delegated_workers", &[("count", "2")])
                .to_ascii_lowercase()
                .contains("worker"),
            "[{loc}] board.section_delegated_workers must not expose Worker"
        );
        assert!(
            !i18n
                .tf("card.from_work", &[("title", "Weather")])
                .to_ascii_lowercase()
                .contains("work:"),
            "[{loc}] card.from_work must use user-friendly task wording"
        );
        let cleaned_bubble = crate::feed::sanitize_user_facing_bubble(
            "能，我派个后台 Worker (work_id w-1795768112373002) 去抓实时数据。\n```rust\nlet worker = \"w-1795768112373002\";\n```",
            &|k| i18n.t(k),
        );
        assert!(
            !cleaned_bubble.contains("Worker")
                && !cleaned_bubble.contains("work_id")
                && cleaned_bubble
                    .contains("let worker = \"w-1795768112373002\";"),
            "[{loc}] default bubble must clean prose jargon while keeping fenced code blocks intact: {cleaned_bubble}"
        );
        let localized_err_bubble = crate::feed::sanitize_user_facing_bubble(
            "chat.status_error",
            &|k| i18n.t(k),
        );
        assert!(
            !localized_err_bubble.starts_with("chat."),
            "[{loc}] raw chat.status_error bubble key must localize: {localized_err_bubble}"
        );
    }

    for dark in [false, true] {
        let options = theme::ThemeOptions {
            mode: if dark {
                theme::ThemeMode::Dark
            } else {
                theme::ThemeMode::Light
            },
            ..Default::default()
        };
        let (feed, cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(options, dark, cx);
            ChatFeed::new(ui, zh.clone(), Some("stage5-mono".into()), cx)
        });

        let frame1 = vec![
            ChatLine::User {
                text: "帮我汇总深圳天气".into(),
            },
            ChatLine::Assistant {
                text: "好的，我来为你查一下深圳天气。".into(),
            },
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: true,
            },
        ];
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stage5-mono".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: frame1.clone(),
                    streaming: None,
                    status: TurnStatus::Running,
                },
                cx,
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("chat-ack-bubble").is_some());
        assert!(cx.debug_bounds("chat-final-bubble").is_none());

        // Frame 2: tool result + temporary intermediate assistant narration while busy.
        let mut frame2 = frame1.clone();
        frame2[2] = ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: "weather".into(),
            call_id: "c1".into(),
            running: false,
        };
        frame2.push(ChatLine::ToolResult {
            text: "ok".into(),
            is_error: false,
        });
        frame2.push(ChatLine::Assistant {
            text: "中间思考：继续核对实时气象台站点".into(),
        });
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stage5-mono".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: frame2.clone(),
                    streaming: Some(4),
                    status: TurnStatus::Running,
                },
                cx,
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("chat-ack-bubble").is_some(),
            "ack bubble must stay mounted on Frame 2 (dark={dark})"
        );
        assert!(
            cx.debug_bounds("chat-final-bubble").is_none(),
            "mid-turn temporary prose must NOT flash as chat-final-bubble (dark={dark})"
        );

        // Frame 3: turn settles with verified final reply -> renders final bubble once.
        let mut frame3 = frame2;
        frame3.push(ChatLine::Assistant {
            text: "## 深圳天气\n晴转多云，25°C。".into(),
        });
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stage5-mono".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: frame3,
                    streaming: None,
                    status: TurnStatus::Completed,
                },
                cx,
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("chat-ack-bubble").is_some());
        assert!(cx.debug_bounds("chat-final-bubble").is_some());
    }
}

#[test]
fn batch1_public_progress_error_and_user_code_sanitization_zh_and_en() {
    let zh = I18n::embedded("Flowy");
    let mut en = I18n::embedded("Flowy");
    en.set_locale(flowy_i18n::Locale::En);

    for (loc, i18n) in [("zh-CN", &zh), ("en", &en)] {
        let search_stage =
            crate::pending_card::sanitize_public_progress_segment(
                "grep: report.md",
                &|k| i18n.t(k),
            )
            .expect("grep maps to workspace search progress");
        assert_eq!(search_stage, i18n.t("chat.progress_searching_workspace"));
        assert!(!search_stage.to_ascii_lowercase().contains("grep"));

        let web_stage = crate::pending_card::sanitize_public_progress_segment(
            "powershell -NoProfile -Command Invoke-WebRequest https://example.com",
            &|k| i18n.t(k),
        )
        .expect("web powershell maps to web fetch progress");
        assert_eq!(web_stage, i18n.t("chat.progress_fetching_web"));
        assert!(!web_stage.to_ascii_lowercase().contains("powershell"));

        let sandbox_stage =
            crate::pending_card::sanitize_public_progress_segment(
                "read_file: sessions/workspaces/w-1795768112373002/report.md",
                &|k| i18n.t(k),
            )
            .expect("read_file maps to workspace search progress");
        assert_eq!(sandbox_stage, i18n.t("chat.progress_searching_workspace"));
        assert!(!sandbox_stage.contains("w-1795768112373002"));
        assert!(!sandbox_stage.contains("sessions/workspaces"));

        let net_err = crate::pending_card::sanitize_public_error_summary(
            "error sending request for url (https://api.example.com): connection refused",
            &|k| i18n.t(k),
        );
        assert_eq!(net_err, i18n.t("chat.error_retry_network"), "[{loc}]");

        let timeout_err = crate::pending_card::sanitize_public_error_summary(
            "powershell command timed out after 120s",
            &|k| i18n.t(k),
        );
        assert_eq!(timeout_err, i18n.t("chat.error_retry_timeout"), "[{loc}]");

        let sys_err = crate::pending_card::sanitize_public_error_summary(
            "powershell exited with exit code 1 at sessions/workspaces/w-1795768112373002",
            &|k| i18n.t(k),
        );
        assert_eq!(sys_err, i18n.t("chat.error_retry_generic"), "[{loc}]");

        // User filenames, valid result URLs, and fenced code remain verbatim.
        let reply = "已完成 `report.md` 更新，来源 https://quote.example.com/600519 。\n```rust\nlet worker = \"w-1795768112373002\";\n```";
        let sanitized =
            crate::feed::sanitize_user_facing_bubble(reply, &|k| i18n.t(k));
        assert!(sanitized.contains("report.md"), "[{loc}] {sanitized}");
        assert!(
            sanitized.contains("https://quote.example.com/600519"),
            "[{loc}] {sanitized}"
        );
        assert!(
            sanitized.contains("let worker = \"w-1795768112373002\";"),
            "[{loc}] fenced code must remain verbatim: {sanitized}"
        );
    }
}

#[gpui::test]
fn round2_t01_f0_live_ui_projection_rebuild_anchors_a_and_b_strictly(
    cx: &mut TestAppContext,
) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let gate_pair = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let reached_a = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let gp = Arc::clone(&gate_pair);
    let wg = Arc::clone(&worker_gate);
    let ra = Arc::clone(&reached_a);
    let st = Arc::clone(&stopped);
    let srv = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            let _ = sock.set_nonblocking(false);
            let gp = Arc::clone(&gp);
            let wg = Arc::clone(&wg);
            let ra = Arc::clone(&ra);
            std::thread::spawn(move || {
                let _ = sock
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let hdr_end = loop {
                    if let Some(p) =
                        buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        break p + 4;
                    }
                    let Ok(n) = sock.read(&mut tmp) else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                };
                let hdrs = String::from_utf8_lossy(&buf[..hdr_end]);
                let clen = hdrs
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < hdr_end + clen {
                    let Ok(n) = sock.read(&mut tmp) else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let Ok(req): Result<serde_json::Value, _> =
                    serde_json::from_slice(&buf[hdr_end..hdr_end + clen])
                else {
                    return;
                };
                let tools: Vec<&str> =
                    req["tools"].as_array().map_or_default(|a| {
                        a.iter()
                            .filter_map(|t| t["function"]["name"].as_str())
                            .collect()
                    });
                let is_router = tools.contains(&"query_work_status");
                let msgs =
                    req["messages"].as_array().cloned().unwrap_or_default();
                let last_user = msgs
                    .iter()
                    .rev()
                    .find_map(|m| {
                        (m["role"].as_str() == Some("user"))
                            .then(|| m["content"].as_str())
                            .flatten()
                    })
                    .unwrap_or("");
                let has_tool_res = msgs
                    .last()
                    .is_some_and(|m| m["role"].as_str() == Some("tool"));

                let send_text = |s: &mut std::net::TcpStream, txt: &str| {
                    let c = serde_json::json!({"id":"1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":txt},"finish_reason":null}]});
                    let f = serde_json::json!({"id":"2","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {c}\n\ndata: {f}\n\ndata: [DONE]\n\n"
                    );
                    let _ = s.flush();
                };

                if tools.is_empty() {
                    send_text(&mut sock, "title");
                    return;
                }
                if is_router {
                    if last_user == "请派发后台任务 A" && !has_tool_res {
                        ra.store(true, Ordering::SeqCst);
                        let pre = serde_json::json!({"id":"a1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"正在安排 A：已收到您的请求，正在准备上下文并在后台派发执行任务。"},"finish_reason":null}]});
                        let _ = write!(
                            sock,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {pre}\n\n"
                        );
                        let _ = sock.flush();
                        let (lk, cv) = &*gp;
                        let mut ok = lk.lock().unwrap();
                        while !*ok {
                            ok = cv.wait(ok).unwrap();
                        }
                        drop(ok);
                        let ack = serde_json::json!({"id":"a2","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"已安排后台执行该命令。"},"finish_reason":null}]});
                        let tc = serde_json::json!({"id":"a3","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c-feed-a","type":"function","function":{"name":"dispatch_work","arguments":"{\"brief\":\"worker-feed-a\",\"mode\":\"read_only\",\"request_id\":\"req-feed-a\"}"}}]},"finish_reason":null}]});
                        let fin = serde_json::json!({"id":"a4","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
                        let _ = write!(
                            sock,
                            "data: {ack}\n\ndata: {tc}\n\ndata: {fin}\n\ndata: [DONE]\n\n"
                        );
                        let _ = sock.flush();
                        return;
                    }
                    if last_user == "不要等待前面任务，直接回复：INPUT_B_OK"
                        && !has_tool_res
                    {
                        send_text(&mut sock, "INPUT_B_OK");
                        return;
                    }
                    if has_tool_res {
                        send_text(&mut sock, "已安排后台执行该命令。");
                        return;
                    }
                    if last_user.contains("[WorkEventBatch]") {
                        send_text(&mut sock, "INPUT_A_OK");
                        return;
                    }
                    send_text(&mut sock, "ok");
                    return;
                }
                if last_user.contains("worker-feed-a") {
                    let (lk, cv) = &*wg;
                    let mut ok = lk.lock().unwrap();
                    while !*ok {
                        ok = cv.wait(ok).unwrap();
                    }
                    drop(ok);
                    send_text(&mut sock, "INPUT_A_OK");
                    return;
                }
                send_text(&mut sock, "worker-ok");
            });
        }
    });

    let root = std::env::temp_dir()
        .join(format!("flowy-feed-f0-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cfg = flowy_agent::LlmConfig {
        api_key: Some("tok".into()),
        provider: "openai".into(),
        model: "m".into(),
        base_url: format!("http://{addr}/v1"),
        ..flowy_agent::LlmConfig::default()
    };
    let handle = flowy_agent::AgentHandle::with_config(root.clone(), cfg);
    handle.set_autonomous_drain(true);
    let rid = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&rid, 50601, "请派发后台任务 A")
        .unwrap();
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(5);
    while (!reached_a.load(Ordering::SeqCst)
        || !handle.chat_history().rows.iter().any(|l| {
            matches!(l, ChatLine::Assistant { text } if text.contains("正在安排 A"))
        }))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    handle
        .submit_router_message(
            &rid,
            50602,
            "不要等待前面任务，直接回复：INPUT_B_OK",
        )
        .unwrap();

    // Release Turn A so ack + dispatch_work settle, then Turn B answers.
    {
        let (lk, cv) = &*gate_pair;
        *lk.lock().unwrap() = true;
        cv.notify_all();
    }
    let deadline2 =
        std::time::Instant::now() + std::time::Duration::from_secs(6);
    while (!handle.session_lines(&rid).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text } if text.contains("INPUT_B_OK"))
    }) || handle.session_status(&rid).is_busy())
        && std::time::Instant::now() < deadline2
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some(rid.clone()), cx)
    });
    let h1 = handle.chat_history();
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid.clone()), h1.clone(), cx);
    });
    cx.read_entity(&feed, |feed, _| {
        let pos_a = feed
            .history
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text } if text == "请派发后台任务 A"))
            .expect("Q_A in feed");
        let pos_b = feed
            .history
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text } if text == "不要等待前面任务，直接回复：INPUT_B_OK"))
            .expect("Q_B in feed");
        let pos_step = feed
            .history
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::ToolCall { name, .. } if name == "dispatch_work"))
            .expect("A's dispatch_work step in feed");
        assert!(
            pos_a < pos_step && pos_step < pos_b,
            "UI ChatFeed must anchor A's steps under Q_A before Q_B: {:?}",
            feed.history.rows
        );
        assert!(
            !feed.projection.fold_meta.is_empty(),
            "A's dispatch step must render inside collapsed fold from first frame"
        );
        assert!(feed.expanded_rows.is_empty());
    });

    {
        let (lk, cv) = &*worker_gate;
        *lk.lock().unwrap() = true;
        cv.notify_all();
    }
    stopped.store(true, Ordering::SeqCst);
    let _ = srv.join();
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}
