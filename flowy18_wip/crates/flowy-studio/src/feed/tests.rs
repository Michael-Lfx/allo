mod streaming;
use super::*;
use flowy_ui as theme;
use gpui::{ListOffset, TestAppContext};

fn user_line(text: impl Into<String>) -> ChatLine {
    ChatLine::User {
        text: text.into(),
        message_id: None,
        submission: None,
    }
}

fn assistant_line(text: impl Into<String>) -> ChatLine {
    ChatLine::Assistant {
        text: text.into(),
        message_id: None,
    }
}

#[gpui::test]
fn s2_t2c_artifact_text_copy_preserves_source_whitespace_and_status_like_text(
    cx: &mut TestAppContext,
) {
    let original = "    code on first line\r\n\r\nchat.status_error\r\n\r\nsource line  \r\n";
    let (_, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed = ChatFeed::new(
            ui,
            I18n::embedded("Flowy"),
            Some("paste-copy".into()),
            cx,
        );
        feed.sync_history(
            Some("paste-copy".into()),
            ChatHistory {
                rows: vec![
                    user_line("Paste the full report"),
                    ChatLine::ArtifactText {
                        text: original.into(),
                    },
                ],
                roles: vec![
                    flowy_agent::ChatLineRole::User,
                    flowy_agent::ChatLineRole::PublicReply,
                ],
                status: TurnStatus::Completed,
                ..ChatHistory::default()
            },
            cx,
        );
        feed
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-final-bubble").is_some());
    let copy = cx
        .debug_bounds("chat-copy-reply")
        .expect("copy action mounted");
    cx.simulate_click(copy.center(), gpui::Modifiers::none());
    let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(clipboard.as_deref(), Some(original));
}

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
        rows.push(user_line(format!("request {index}")));
        rows.push(assistant_line(format!("answer {index}")));
    }
    rows.extend([
        user_line("make report"),
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "write".into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "publish".into(),
            is_error: false,
        },
        assistant_line("Report ready"),
        ChatLine::Artifact {
            artifact_id: "report-id".into(),
        },
    ]);
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("source".into()), ChatHistory { pending_user_rows: 0, rows, status: TurnStatus::Completed, streaming: None, ..ChatHistory::default() }, cx);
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
fn foreground_wait_belongs_to_panel_with_or_without_steps(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("steps".into()), cx)
    });
    let mut history = ChatHistory {
        rows: vec![
            user_line("previous"),
            ChatLine::Tool {
                text: "old detail".into(),
            },
            assistant_line("done"),
            user_line("current"),
        ],
        question_statuses: vec![QuestionTurnStatus {
            origin_key: "turn:1".into(),
            turn_index: 1,
            phase: flowy_agent::QuestionTurnPhase::Processing,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        }],
        status: TurnStatus::Running,
        ..ChatHistory::default()
    };
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("steps".into()), history.clone(), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-question-status").is_none());

    // Keep the question status unchanged as the first step arrives.
    history.rows.push(ChatLine::Tool {
        text: "detail".into(),
    });
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some("steps".into()), history, cx);
        assert!(feed.projection.fold_meta[&4].live);
        assert_eq!(feed.projection.fold_meta[&4].step_count, 1);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-question-status").is_none());
}

#[gpui::test]
fn folding_a_read_detail_returns_to_its_turn_control(cx: &mut TestAppContext) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("fold".into()), cx)
    });
    let mut rows = vec![
        user_line("request"),
        ChatLine::Tool {
            text: "first detail".into(),
        },
        ChatLine::Tool {
            text: "second detail".into(),
        },
        assistant_line("**answer**"),
    ];
    rows.extend((0..100).map(|id| user_line(format!("next {id}"))));
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("fold".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows,
                streaming: None,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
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
            .map(|i| assistant_line(format!("Message {i}")))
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
            feed.sync_rows(Some("second".into()), vec![user_line("other")], cx);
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
                user_line("Question"),
                assistant_line("Answer"),
                ChatLine::ToolCall {
                    name: "read".into(),
                    target: "file.rs".into(),
                    call_id: "call-1".into(),
                    running: true,
                },
            ]
            .into_iter()
            .chain((0..100).map(|i| assistant_line(format!("History row {i}"))))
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
            assert_eq!(feed.cleaned_replies[1].get(), Some(&None));
            rows[1] = assistant_line(format!(
                "[WorkEventBatch]First line\nSecond line\n{}",
                "streamed words ".repeat(220)
            ));
            rows[2] = ChatLine::ToolCall {
                name: "read".into(),
                target: "file.rs".into(),
                call_id: "call-1".into(),
                running: false,
            };
            feed.sync_rows(Some("first".into()), rows, cx);
            assert_eq!(feed.row_ids, original_ids);
            assert!(feed.cleaned_replies[1].get().is_none());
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
            assert!(feed.cleaned_replies[2].get().is_some_and(|text| {
                text.as_deref().is_some_and(|s| s.starts_with("First line"))
            }));
            assert_eq!(feed.list.logical_scroll_top().item_ix, 2);
            assert_eq!(feed.list.logical_scroll_top().offset_in_item, px(3.));
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(flowy_i18n::Locale::Ar);
            feed.sync_i18n(i18n, cx);
            assert!(feed.cleaned_replies[2].get().is_none());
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
        .map(|i| assistant_line(format!("Earlier reply {i}")))
        .collect();
    base_rows.push(user_line("Build a launch page"));
    base_rows.push(assistant_line("**Working** on it\n```html\n<main>draft"));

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
                ..ChatHistory::default()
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
    *finished_rows.last_mut().unwrap() =
        assistant_line("**Done** building\n```html\n<main>final</main>\n```");
    cx.update(|_, cx| {
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stream-md".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: finished_rows,
                    streaming: None,
                    status: TurnStatus::Idle,
                    ..ChatHistory::default()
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
        user_line("build deck"),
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
        user_line("build decks"),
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
            user_line("stop me"),
            ChatLine::Status {
                text: "chat.status_stopped".into(),
            },
        ],
        status: TurnStatus::Stopped,
        streaming: None,
        ..ChatHistory::default()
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
        next.rows.push(user_line("continue"));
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
        user_line("Build report"),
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
        user_line("Build report"),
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
        user_line("Build report"),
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
        user_line("deliver alpha"),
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
        user_line("deliver beta"),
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
        user_line("帮我汇总深圳天气"),
        assistant_line("我先核对天气源再整理结果。"),
        ChatLine::Reasoning {
            text: "Inspecting local weather adapter".into(),
            duration_secs: 1,
            live: false,
        },
        assistant_line("中间补充：继续检索详情。"),
        ChatLine::ToolCall {
            name: "read".into(),
            target: "weather.json".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "ok".into(),
            is_error: false,
        },
    ];
    let mut completed_rows = mid_turn_rows.clone();
    completed_rows
        .push(assistant_line("## 深圳天气结论\n今天晴朗，气温 24°C。"));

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
                    ..ChatHistory::default()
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
                    ..ChatHistory::default()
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
        assert_eq!(
            copy_b.origin.x + gpui::px(7.),
            final_b.origin.x,
            "copy glyph aligns with reply text (dark={dark})"
        );
        assert_eq!(
            copy_b.origin.y - final_b.bottom(),
            gpui::px(1.),
            "action button sits just below the reply (dark={dark})"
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
                        message_id: None,
                        submission: None,
                    },
                    assistant_line("先检查环境配置。"),
                    ChatLine::ToolCall {
                        name: "read".into(),
                        target: "config.toml".into(),
                        call_id: "q1".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        call_id: String::new(),
                        text: "ok".into(),
                        is_error: false,
                    },
                    assistant_line("已完成最新汇总结论。"),
                    ChatLine::Artifact {
                        artifact_id: "report".into(),
                    },
                ],
                streaming: None,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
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

    let attachment = cx.debug_bounds("chat-artifact-preview").unwrap();
    assert!(final_bubble.bottom() <= attachment.top());
    assert!(attachment.bottom() <= final_bar_before.top());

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
            QuoteMessage::from_active_quote(crate::quote::ActiveQuote::plain(
                crate::quote::QuoteRole::Assistant,
                "已完成最新汇总结论。",
            )),
            QuoteMessage::from_active_quote(crate::quote::ActiveQuote::plain(
                crate::quote::QuoteRole::User,
                "请基于上文继续核对",
            )),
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
                    user_line(format!(
                            "> \u{275d} Flowy: {}\n\n请总结一下这个长表格与多列宽数据的输出效果",
                            "超级长的中文单行引用摘要预览文本不应该撑破窄窗口圆角用户气泡宽度"
                                .repeat(2)
                        )),
                    assistant_line("好的"),
                    ChatLine::ToolCall {
                        name: "read".into(),
                        target: "report.md".into(),
                        call_id: "n1".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        call_id: String::new(),
                        text: "ok".into(),
                        is_error: false,
                    },
                    assistant_line("| ColumnOneVeryWideHeader | ColumnTwoVeryWideHeader | ColumnThreeVeryWideHeader | ColumnFourVeryWideHeader |\n| --- | --- | --- | --- |\n| value_one_unbroken_token_1234567890 | value_two_unbroken_token_1234567890 | value_three_unbroken_token_1234567890 | value_four_unbroken_token_1234567890 |"),
                ],
                streaming: None,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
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
        user_line("Build deck"),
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
            message_id: None,
            submission: None,
        },
        assistant_line("You can share the deck."),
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
        user_line("Turn 1"),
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
        user_line("Turn 2 revise"),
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
        user_line("Turn 1"),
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
        user_line("Turn 2"),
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

    lines.push(user_line("Turn 3"));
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
            user_line("Turn 1"),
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
            user_line("Turn 2"),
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
        ..ChatHistory::default()
    };
    let s2_history = ChatHistory {
        pending_user_rows: 0,
        rows: vec![
            user_line("Clean session"),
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
        ..ChatHistory::default()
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
    assert!(!line_affects_deliverables_cache(&assistant_line("hi")));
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
        call_id: String::new(),
        text: "ok".into(),
        is_error: false,
    }));
    assert!(!line_affects_deliverables_cache(&ChatLine::Status {
        text: "done".into(),
    }));

    assert!(line_affects_deliverables_cache(&user_line("next")));
    assert!(line_affects_deliverables_cache(&ChatLine::ToolResult {
        call_id: String::new(),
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
        user_line("build deck"),
        ChatLine::FileChanges {
            files: vec![flowy_agent::FileEntry {
                path: r"C:\Work\deck.pptx".into(),
                change: flowy_agent::FileChangeKind::Add,
                added: 10,
                removed: 0,
                binary: false,
            }],
        },
        user_line("stream commentary"),
        assistant_line("Starting"),
    ];

    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("s-stream".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: rows.clone(),
                streaming: Some(3),
                status: TurnStatus::Running,
                ..ChatHistory::default()
            },
            cx,
        );
        assert_eq!(feed.all_deliverable_items().map_or(0, |v| v.len()), 1);
        assert!(!feed.has_trace_attention());
    });

    // Pure Assistant text growth bypasses cache rebuild and keeps all cached deliverables.
    if let ChatLine::Assistant { text, .. } = &mut rows[3] {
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
                ..ChatHistory::default()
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
                ..ChatHistory::default()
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
            user_line("帮我汇总深圳天气"),
            assistant_line("好的，我来为你查一下深圳天气。"),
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
                    ..ChatHistory::default()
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
            call_id: String::new(),
            text: "ok".into(),
            is_error: false,
        });
        frame2.push(assistant_line("中间思考：继续核对实时气象台站点"));
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stage5-mono".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: frame2.clone(),
                    streaming: Some(4),
                    status: TurnStatus::Running,
                    ..ChatHistory::default()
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
        frame3.push(assistant_line("## 深圳天气\n晴转多云，25°C。"));
        feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("stage5-mono".into()),
                ChatHistory {
                    pending_user_rows: 0,
                    rows: frame3,
                    streaming: None,
                    status: TurnStatus::Completed,
                    ..ChatHistory::default()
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
                let _ = sock.set_read_timeout(Some(feed_wait_secs(5)));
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
                    .filter(|m| !is_dynamic_context_tail_msg(m))
                    .find_map(|m| {
                        (m["role"].as_str() == Some("user"))
                            .then(|| m["content"].as_str())
                            .flatten()
                    })
                    .unwrap_or("");
                let has_tool_res = latest_non_tail_message(&msgs)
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

    let root = crate::test_support::temp_test_path("feed-f0");
    let _ = std::fs::remove_dir_all(&root);
    let cfg = flowy_agent::LlmConfig {
        api_key: Some("tok".into()),
        provider: "openai".into(),
        model: "m".into(),
        base_url: format!("http://{addr}/v1"),
        ..flowy_agent::LlmConfig::default()
    };
    let handle = flowy_agent::AgentHandle::with_config(root.clone(), cfg);
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: vec![Arc::clone(&gate_pair), Arc::clone(&worker_gate)],
        srv: Some(srv),
    };
    handle.set_autonomous_drain(true);
    let rid = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&rid, 50601, "请派发后台任务 A")
        .unwrap();
    let deadline = std::time::Instant::now() + feed_wait_secs(5);
    while (!reached_a.load(Ordering::SeqCst)
        || !handle.chat_history().rows.iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("正在安排 A"))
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
    let deadline2 = std::time::Instant::now() + feed_wait_secs(6);
    while (!handle.session_lines(&rid).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("INPUT_B_OK"))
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
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "请派发后台任务 A"))
            .expect("Q_A in feed");
        let pos_b = feed
            .history
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "不要等待前面任务，直接回复：INPUT_B_OK"))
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

    drop(cleanup);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

fn feed_wait_secs(base_secs: u64) -> std::time::Duration {
    flowy_core::test_wait_timeout(std::time::Duration::from_secs(base_secs))
}

struct S2MockCleanup {
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    gates: Vec<std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    srv: Option<std::thread::JoinHandle<()>>,
}

impl Drop for S2MockCleanup {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for g in &self.gates {
            let (lk, cv) = &**g;
            let mut ok =
                lk.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *ok = true;
            drop(ok);
            cv.notify_all();
        }
        if let Some(h) = self.srv.take() {
            let _ = h.join();
        }
    }
}

fn is_dynamic_context_tail_msg(m: &serde_json::Value) -> bool {
    m["role"].as_str() == Some("user")
        && m["content"].as_str().is_some_and(|text| {
            let trimmed = text.trim_start();
            trimmed.starts_with("[ChildWorksReadOnlySnapshot]")
                || trimmed.starts_with("[ActiveTurnSubmissionContext]")
                || trimmed.starts_with("[WorkEventBatchAnnouncement]")
                || trimmed.starts_with("[TurnOutputWorkspace]")
                || trimmed.starts_with("[ProviderCapabilities]")
                || trimmed.starts_with("[ConfirmedSingleFileTarget]")
                || trimmed.starts_with("[DependencyContext]")
                || trimmed.starts_with("[DeferredToolsAvailable]")
        })
}

fn mock_turn_output_dir<'a>(
    msgs: &'a [serde_json::Value],
    sys: &'a str,
) -> &'a str {
    let source = msgs
        .iter()
        .rev()
        .filter_map(|m| m["content"].as_str())
        .find(|t| t.contains("current turn output directory: "))
        .unwrap_or(sys);
    source
        .split("current turn output directory: ")
        .nth(1)
        .and_then(|s| s.lines().next())
        .and_then(|s| s.split(". Use write_file").next())
        .map(|s| s.trim().trim_end_matches('.'))
        .filter(|s| !s.is_empty())
        .unwrap_or(".")
}

fn latest_non_tail_message(
    msgs: &[serde_json::Value],
) -> Option<&serde_json::Value> {
    msgs.iter().rev().find(|m| !is_dynamic_context_tail_msg(m))
}

fn parse_mock_chat_req(
    req: &serde_json::Value,
) -> (Vec<String>, bool, String, bool) {
    let tools: Vec<String> = req["tools"].as_array().map_or_default(|a| {
        a.iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
            .collect()
    });
    let is_router = tools.iter().any(|t| t == "query_work_status");
    let msgs = req["messages"].as_array().cloned().unwrap_or_default();
    let last_user = msgs
        .iter()
        .rev()
        .filter(|m| !is_dynamic_context_tail_msg(m))
        .find_map(|m| {
            (m["role"].as_str() == Some("user"))
                .then(|| m["content"].as_str())
                .flatten()
        })
        .unwrap_or("")
        .to_owned();
    let has_tool_res = latest_non_tail_message(&msgs)
        .is_some_and(|m| m["role"].as_str() == Some("tool"));
    (tools, is_router, last_user, has_tool_res)
}

fn write_sse_chunks(s: &mut std::net::TcpStream, chunks: &[&str], gap_ms: u64) {
    use std::io::Write;
    let _ = write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    let _ = s.flush();
    for (idx, chunk) in chunks.iter().enumerate() {
        let c = if idx == 0 {
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":chunk},"finish_reason":null}]})
        } else {
            serde_json::json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":chunk},"finish_reason":null}]})
        };
        let _ = write!(s, "data: {c}\n\n");
        let _ = s.flush();
        if gap_ms > 0 && idx + 1 < chunks.len() {
            std::thread::sleep(std::time::Duration::from_millis(gap_ms));
        }
    }
    let f = serde_json::json!({"id":"f","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
    let _ = write!(s, "data: {f}\n\ndata: [DONE]\n\n");
    let _ = s.flush();
}

fn write_sse_gated_pre_tool_dispatch(
    sock: &mut std::net::TcpStream,
    pre_text: &str,
    reached: &std::sync::atomic::AtomicBool,
    gate: &(std::sync::Mutex<bool>, std::sync::Condvar),
    call_id: &str,
    dispatch_args_json: &str,
) -> std::io::Result<()> {
    use std::io::Write;
    let pre = serde_json::json!({"id":"p1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":pre_text},"finish_reason":null}]});
    write!(
        sock,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {pre}\n\n"
    )?;
    sock.flush()?;
    reached.store(true, std::sync::atomic::Ordering::SeqCst);
    let (lk, cv) = gate;
    let mut ok = lk.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    while !*ok {
        ok = cv
            .wait(ok)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    drop(ok);
    let tc = serde_json::json!({"id":"p2","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":call_id,"type":"function","function":{"name":"dispatch_work","arguments":dispatch_args_json}}]},"finish_reason":null}]});
    let fin = serde_json::json!({"id":"p3","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
    write!(sock, "data: {tc}\n\ndata: {fin}\n\ndata: [DONE]\n\n")?;
    sock.flush()
}

fn read_http_json_request(
    sock: &mut std::net::TcpStream,
) -> Option<serde_json::Value> {
    use std::io::Read;
    let _ = sock.set_nonblocking(false);
    let _ = sock.set_read_timeout(Some(feed_wait_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    let hdr_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        let n = sock.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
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
        let n = sock.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    serde_json::from_slice(&buf[hdr_end..hdr_end + clen]).ok()
}

#[gpui::test]
fn s2_t0_baseline_timings_short_long_and_pre_tool_repro(
    cx: &mut TestAppContext,
) {
    use std::net::TcpListener;
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    let pre_tool_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let reached_pre_tool = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let ptg = Arc::clone(&pre_tool_gate);
    let rpt = Arc::clone(&reached_pre_tool);
    let st = Arc::clone(&stopped);
    let srv = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let ptg = Arc::clone(&ptg);
            let rpt = Arc::clone(&rpt);
            std::thread::spawn(move || {
                let Some(req) = read_http_json_request(&mut sock) else {
                    return;
                };
                let (tools, is_router, last_user, has_tool_res) =
                    parse_mock_chat_req(&req);
                if tools.is_empty() {
                    write_sse_chunks(&mut sock, &["CSV"], 0);
                    return;
                }
                if is_router {
                    if last_user == "CSV 是什么？" && !has_tool_res {
                        write_sse_chunks(
                            &mut sock,
                            &[
                                "CSV 是用分隔符（常见为逗号）",
                                "保存纯文本表格数据的文件格式。",
                            ],
                            15,
                        );
                        return;
                    }
                    if last_user == "详细解释 CSV 的结构、转义规则和编码注意点"
                        && !has_tool_res
                    {
                        write_sse_chunks(
                            &mut sock,
                            &[
                                "CSV（Comma-Separated Values）由多行文本记录组成，",
                                "每行用逗号分隔各个字段，首行通常作为列名表头。\n\n",
                                "1. **引号与转义**：当字段内部包含逗号、换行符或双引号时，",
                                "需要用英文双引号包裹整个字段，并将字段内的双引号写为连续两个双引号 `\"\"`。\n",
                                "2. **编码兼容性**：跨平台传输建议统一使用 UTF-8；",
                                "若需兼容旧版 Excel 直接双击打开，可考虑带 BOM 的 UTF-8。",
                            ],
                            15,
                        );
                        return;
                    }
                    if last_user == "帮我查一下深圳今天的天气" && !has_tool_res
                    {
                        let _ = write_sse_gated_pre_tool_dispatch(
                            &mut sock,
                            "深圳今天（2026-11-30）多云转晴，气温 22°C 到 27°C，适合户外出行。",
                            &rpt,
                            &ptg,
                            "c-t0-sz",
                            "{\"brief\":\"t0-sz-weather\",\"mode\":\"read_only\",\"request_id\":\"req-t0-sz\"}",
                        );
                        return;
                    }
                    if has_tool_res {
                        write_sse_chunks(&mut sock, &[""], 0);
                        return;
                    }
                    if last_user.contains("[WorkEventBatch]") {
                        write_sse_chunks(
                            &mut sock,
                            &[
                                "已核实：深圳今天多云转晴，22°C–27°C（来源：https://weather.example.com/sz 截至：2026-11-30 15:00）。",
                            ],
                            0,
                        );
                        return;
                    }
                }
                if last_user.contains("t0-sz-weather") {
                    write_sse_chunks(
                        &mut sock,
                        &[
                            "深圳今天多云转晴，22°C–27°C（来源：https://weather.example.com/sz 截至：2026-11-30 15:00）。",
                        ],
                        0,
                    );
                    return;
                }
                write_sse_chunks(&mut sock, &["ok"], 0);
            });
        }
    });
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: vec![Arc::clone(&pre_tool_gate)],
        srv: Some(srv),
    };

    let root = crate::test_support::temp_test_path("flowy-feed-s2-t0");
    let _ = std::fs::remove_dir_all(&root);
    let cfg = flowy_agent::LlmConfig {
        api_key: Some("tok".into()),
        provider: "openai".into(),
        model: "m".into(),
        base_url: format!("http://{addr}/v1"),
        ..flowy_agent::LlmConfig::default()
    };
    let handle =
        flowy_agent::AgentHandle::with_config(root.clone(), cfg.clone());
    handle.set_autonomous_drain(true);
    let rid = handle.create_router_session().unwrap();

    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some(rid.clone()), cx)
    });

    let drive_pure_chat =
        |prompt: &str, expected_sub: &str, cx: &mut gpui::VisualTestContext| {
            let t0 = Instant::now();
            handle.submit_router_message(&rid, 61001, prompt).unwrap();
            let mut first_delta_ms = None;
            let mut first_public_body_ms = None;
            let mut first_public_frame = None;
            let mut frame = 0usize;
            let deadline = t0 + feed_wait_secs(6);
            loop {
                let h = handle.chat_history();
                feed.update(cx, |feed, cx| {
                    feed.sync_history(Some(rid.clone()), h.clone(), cx);
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                frame += 1;
                let now_ms = t0.elapsed().as_millis();
                if first_delta_ms.is_none()
                    && h.rows.iter().any(|l| match l {
                        ChatLine::Assistant { text, .. }
                        | ChatLine::Reasoning { text, .. } => {
                            text.contains("CSV")
                        }
                        _ => false,
                    })
                {
                    first_delta_ms = Some(now_ms);
                }
                if first_public_body_ms.is_none()
                    && cx.debug_bounds("chat-final-bubble").is_some()
                {
                    first_public_body_ms = Some(now_ms);
                    first_public_frame = Some(frame);
                }
                if !h.status.is_busy()
                && h.rows.iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains(expected_sub))
                })
            {
                let settled_ms = t0.elapsed().as_millis();
                return (
                    first_delta_ms,
                    first_public_body_ms,
                    first_public_frame,
                    settled_ms,
                    frame,
                );
            }
                assert!(
                    Instant::now() < deadline,
                    "timeout waiting for pure chat `{prompt}`: {:?}",
                    h.rows
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

    // 1) Pure chat short
    let (s_delta, s_pub, s_pub_frame, s_settled, s_frames) =
        drive_pure_chat("CSV 是什么？", "纯文本表格数据", cx);
    assert_eq!(handle.child_works(&rid).len(), 0);

    // 2) Pure chat long (new session for clean frame/bounds isolation)
    let rid_long = handle.create_router_session().unwrap();
    let t_long_0 = Instant::now();
    handle
        .submit_router_message(
            &rid_long,
            61002,
            "详细解释 CSV 的结构、转义规则和编码注意点",
        )
        .unwrap();
    let mut l_delta = None;
    let mut l_pub = None;
    let mut l_pub_frame = None;
    let mut l_frames = 0usize;
    let deadline_long = t_long_0 + feed_wait_secs(6);
    let l_settled = loop {
        let h = handle.chat_history();
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some(rid_long.clone()), h.clone(), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        l_frames += 1;
        let now_ms = t_long_0.elapsed().as_millis();
        if l_delta.is_none()
            && h.rows.iter().any(|l| match l {
                ChatLine::Assistant { text, .. }
                | ChatLine::Reasoning { text, .. } => text.contains("CSV"),
                _ => false,
            })
        {
            l_delta = Some(now_ms);
        }
        if l_pub.is_none() && cx.debug_bounds("chat-final-bubble").is_some() {
            l_pub = Some(now_ms);
            l_pub_frame = Some(l_frames);
        }
        if !h.status.is_busy()
            && h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("带 BOM 的 UTF-8"))
            })
        {
            break t_long_0.elapsed().as_millis();
        }
        assert!(Instant::now() < deadline_long, "timeout long chat");
        std::thread::sleep(Duration::from_millis(5));
    };

    // 3) Pre-tool final-looking prose -> dispatch_work -> Worker settles
    let rid_tool = handle.create_router_session().unwrap();
    let t_tool_0 = Instant::now();
    handle
        .submit_router_message(&rid_tool, 61003, "帮我查一下深圳今天的天气")
        .unwrap();
    let deadline_pt = t_tool_0 + feed_wait_secs(5);
    while !reached_pre_tool.load(Ordering::SeqCst)
        || !handle.chat_history().rows.iter().any(|l| match l {
            ChatLine::Assistant { text, .. }
            | ChatLine::Reasoning { text, .. } => text.contains("适合户外出行"),
            _ => false,
        })
    {
        assert!(
            Instant::now() < deadline_pt,
            "timeout waiting pre-tool delta"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let pt_delta_ms = Some(t_tool_0.elapsed().as_millis());
    let h_pre_tool = handle.chat_history();
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid_tool.clone()), h_pre_tool.clone(), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let leaked_final_bubble = cx.debug_bounds("chat-final-bubble").is_some();
    let leaked_ack_bubble = cx.debug_bounds("chat-ack-bubble").is_some();

    // Release gate so dispatch_work runs & worker finishes cleanly even before assertion.
    {
        let (lk, cv) = &*pre_tool_gate;
        *lk.lock().unwrap() = true;
        cv.notify_all();
    }
    let mut t_tool_req_ms = None;
    let mut t_receipt_ms = None;
    let mut t_final_pub_ms = None;
    let deadline_done = t_tool_0 + feed_wait_secs(8);
    let t_tool_settled_ms = loop {
        let h = handle.chat_history();
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some(rid_tool.clone()), h.clone(), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let now_ms = t_tool_0.elapsed().as_millis();
        if t_tool_req_ms.is_none()
            && h.rows
                .iter()
                .any(|l| matches!(l, ChatLine::ToolCall { .. }))
        {
            t_tool_req_ms = Some(now_ms);
        }
        if t_receipt_ms.is_none() && !handle.child_works(&rid_tool).is_empty() {
            t_receipt_ms = Some(now_ms);
        }
        if t_final_pub_ms.is_none()
            && h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("已核实") || text.contains("22°C–27°C"))
            })
        {
            t_final_pub_ms = Some(now_ms);
        }
        if !handle.has_busy_session()
            && handle
                .child_works(&rid_tool)
                .iter()
                .any(|w| w.state == flowy_agent::ChildWorkState::Completed)
            && t_final_pub_ms.is_some()
        {
            break now_ms;
        }
        assert!(Instant::now() < deadline_done, "timeout tool turn");
        std::thread::sleep(Duration::from_millis(5));
    };

    eprintln!(
        "[S2-T0-BASELINE] short(delta={s_delta:?}ms, public={s_pub:?}ms@frame={s_pub_frame:?}, settled={s_settled}ms, frames={s_frames}) | long(delta={l_delta:?}ms, public={l_pub:?}ms@frame={l_pub_frame:?}, settled={l_settled}ms, frames={l_frames}) | pre_tool(delta={pt_delta_ms:?}ms, tool_req={t_tool_req_ms:?}ms, receipt={t_receipt_ms:?}ms, public_body={t_final_pub_ms:?}ms, settled={t_tool_settled_ms}ms, leaked_final={leaked_final_bubble}, leaked_ack={leaked_ack_bubble})"
    );

    drop(cleanup);
    drop(handle);

    // Reopen verification for pure short, pure long, and tool session
    let reopened = flowy_agent::AgentHandle::with_config(root.clone(), cfg);
    assert!(reopened.session_lines(&rid).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("纯文本表格数据"))
    }));
    assert!(reopened.session_lines(&rid_long).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("带 BOM 的 UTF-8"))
    }));
    assert!(reopened.session_lines(&rid_tool).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("22°C–27°C"))
    }));
    drop(reopened);
    let _ = std::fs::remove_dir_all(root);

    // Repro Counterexample 1: pre-tool final-looking prose MUST NOT enter public chat bubbles!
    assert!(
        !leaked_final_bubble && !leaked_ack_bubble,
        "S2-T0 REPRO: unconfirmed pre-tool prose entered public chat before tool_start/acceptance (leaked_final={leaked_final_bubble}, leaked_ack={leaked_ack_bubble})"
    );
}

#[gpui::test]
fn s2_t1_ux01_ux02_status_identity_switch_reopen_and_legacy_history(
    cx: &mut gpui::TestAppContext,
) {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let stopped = Arc::new(AtomicBool::new(false));
    let dispatch_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let reached_pre_tool = Arc::new(AtomicBool::new(false));
    let reached_worker = Arc::new(AtomicBool::new(false));
    let req_log = Arc::new(Mutex::new(Vec::<String>::new()));

    let stopped_bg = Arc::clone(&stopped);
    let gate_bg = Arc::clone(&dispatch_gate);
    let wgate_bg = Arc::clone(&worker_gate);
    let rpt_bg = Arc::clone(&reached_pre_tool);
    let rw_bg = Arc::clone(&reached_worker);
    let log_bg = Arc::clone(&req_log);
    listener.set_nonblocking(true).expect("nonblocking");
    let srv = std::thread::spawn(move || {
        while !stopped_bg.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let gt = Arc::clone(&gate_bg);
            let wgt = Arc::clone(&wgate_bg);
            let rpt = Arc::clone(&rpt_bg);
            let rw = Arc::clone(&rw_bg);
            let rlog = Arc::clone(&log_bg);
            std::thread::spawn(move || {
                let Some(body) = read_http_json_request(&mut sock) else {
                    return;
                };
                let (tools, is_router, last_user, has_tool_res) =
                    parse_mock_chat_req(&body);
                rlog.lock().unwrap().push(format!(
                    "router={is_router} tools={} has_tool={has_tool_res} last_user={}",
                    tools.len(),
                    last_user.chars().take(40).collect::<String>()
                ));
                if tools.is_empty() {
                    write_sse_chunks(&mut sock, &["标题"], 0);
                    return;
                }
                if is_router {
                    if last_user == "CSV 是什么？" && !has_tool_res {
                        write_sse_chunks(
                            &mut sock,
                            &["CSV 是逗号分隔的纯文本表格格式。"],
                            0,
                        );
                        return;
                    }
                    if last_user == "帮我查一下深圳今天的天气" && !has_tool_res
                    {
                        if let Err(err) = write_sse_gated_pre_tool_dispatch(
                            &mut sock,
                            "深圳今天（2026-11-30）多云转晴，气温 22°C 到 27°C，适合户外出行。",
                            &rpt,
                            &gt,
                            "c-t1",
                            "{\"brief\":\"查询深圳今日天气\",\"mode\":\"read_only\",\"request_id\":\"req-t1-sz\"}",
                        ) {
                            rlog.lock()
                                .unwrap()
                                .push(format!("sse_pre_err={err}"));
                        }
                        return;
                    }
                    if has_tool_res {
                        write_sse_chunks(&mut sock, &["已收到。"], 0);
                        return;
                    }
                    if last_user.contains("[WorkEventBatch]") {
                        write_sse_chunks(
                            &mut sock,
                            &["深圳今日晴，气温 24°C，空气优良。"],
                            0,
                        );
                        return;
                    }
                }
                if last_user.contains("查询深圳今日天气") {
                    rw.store(true, Ordering::SeqCst);
                    let (lk, cv) = &*wgt;
                    let mut ok = lk.lock().unwrap();
                    while !*ok {
                        ok = cv.wait(ok).unwrap();
                    }
                    drop(ok);
                    write_sse_chunks(
                        &mut sock,
                        &["深圳今日晴，气温 24°C，空气优良。"],
                        0,
                    );
                    return;
                }
                write_sse_chunks(&mut sock, &["ok"], 0);
            });
        }
    });
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: vec![Arc::clone(&dispatch_gate), Arc::clone(&worker_gate)],
        srv: Some(srv),
    };

    let root = crate::test_support::temp_test_path("flowy-feed-s2-t1");
    let _ = std::fs::remove_dir_all(&root);
    let cfg = flowy_agent::LlmConfig {
        api_key: Some("tok".into()),
        provider: "openai".into(),
        model: "m".into(),
        base_url: format!("http://{addr}/v1"),
        ..flowy_agent::LlmConfig::default()
    };
    let handle =
        flowy_agent::AgentHandle::with_config(root.clone(), cfg.clone());
    handle.set_autonomous_drain(true);
    let rid_a = handle.create_router_session().unwrap();
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some(rid_a.clone()), cx)
    });

    // 1) Frame 1 right after submit (before first delta): Processing is owned by the panel.
    handle
        .submit_router_message(&rid_a, 62001, "帮我查一下深圳今天的天气")
        .unwrap();
    let h0 = handle.chat_history();
    assert_eq!(h0.question_statuses.len(), 1);
    assert_eq!(
        h0.question_statuses[0].phase,
        flowy_agent::QuestionTurnPhase::Processing
    );
    let origin_key_a = h0.question_statuses[0].origin_key.clone();
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid_a.clone()), h0.clone(), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("chat-question-status").is_none(),
        "foreground processing must not duplicate the panel status"
    );

    // Wait pre-tool delta while dispatch_gate is still locked.
    let deadline = Instant::now() + feed_wait_secs(5);
    while !reached_pre_tool.load(Ordering::SeqCst)
        || !handle.chat_history().rows.iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } | ChatLine::Reasoning { text, .. } if text.contains("适合户外出行"))
        })
    {
        let h_diag = handle.chat_history();
        assert!(
            Instant::now() < deadline,
            "timeout waiting pre-tool delta: reached={}, reqs={:?}, status={:?}, streaming={:?}, qs={:?}, rows={:?}",
            reached_pre_tool.load(Ordering::SeqCst),
            req_log.lock().unwrap(),
            h_diag.status,
            h_diag.streaming,
            h_diag.question_statuses,
            h_diag.rows
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let h_pre = handle.chat_history();
    assert_eq!(h_pre.question_statuses[0].origin_key, origin_key_a);
    assert_eq!(
        h_pre.question_statuses[0].phase,
        flowy_agent::QuestionTurnPhase::Processing,
        "must not promise scheduled before acceptance"
    );
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid_a.clone()), h_pre.clone(), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-final-bubble").is_none());
    assert!(cx.debug_bounds("chat-ack-bubble").is_none());
    assert!(cx.debug_bounds("chat-question-status").is_none());
    // Opening and closing live steps must never restore the placeholder.
    for expanded in [true, false] {
        let fold = cx.debug_bounds("chat-turn-fold").unwrap();
        cx.simulate_click(fold.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        feed.update(cx, |feed, _| {
            assert_eq!(
                feed.projection.folds.values().next().unwrap().expanded,
                expanded
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("chat-question-status").is_none());
        assert!(cx.debug_bounds("chat-final-bubble").is_none());
        assert!(cx.debug_bounds("chat-ack-bubble").is_none());
    }

    // Release dispatch gate -> Worker is created & running under SAME origin_key!
    {
        let (lk, cv) = &*dispatch_gate;
        *lk.lock().unwrap() = true;
        cv.notify_all();
    }
    let deadline = Instant::now() + feed_wait_secs(5);
    while !reached_worker.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "timeout waiting worker");
        std::thread::sleep(Duration::from_millis(5));
    }
    let h_scheduled = handle.chat_history();
    assert_eq!(h_scheduled.question_statuses.len(), 1);
    assert_eq!(h_scheduled.question_statuses[0].origin_key, origin_key_a);
    assert!(matches!(
        h_scheduled.question_statuses[0].phase,
        flowy_agent::QuestionTurnPhase::Queued
            | flowy_agent::QuestionTurnPhase::Running
    ));
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid_a.clone()), h_scheduled, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-question-status").is_some());
    assert!(cx.debug_bounds("chat-final-bubble").is_none());

    // 2) Switch to session B (UX-01 pure direct chat) while A stays running, then switch back!
    let rid_b = handle.create_router_session().unwrap();
    handle.select_session(&rid_b).unwrap();
    handle
        .submit_router_message(&rid_b, 62002, "CSV 是什么？")
        .unwrap();
    let deadline_b = Instant::now() + feed_wait_secs(5);
    loop {
        let hb = handle.chat_history();
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some(rid_b.clone()), hb.clone(), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if !hb.status.is_busy()
            && hb.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("纯文本表格格式"))
            })
        {
            assert!(
                hb.question_statuses.is_empty(),
                "completed pure chat should settle cleanly without lingering badge: {:?}",
                hb.question_statuses
            );
            assert!(cx.debug_bounds("chat-final-bubble").is_some());
            assert_eq!(handle.child_works(&rid_b).len(), 0);
            break;
        }
        assert!(Instant::now() < deadline_b, "timeout waiting session B");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Switch back to A -> status identity preserved, release worker to settle cleanly.
    handle.select_session(&rid_a).unwrap();
    let h_back = handle.chat_history();
    assert_eq!(h_back.question_statuses[0].origin_key, origin_key_a);
    {
        let (lk, cv) = &*worker_gate;
        *lk.lock().unwrap() = true;
        cv.notify_all();
    }
    let deadline_done = Instant::now() + feed_wait_secs(6);
    loop {
        let idle = !handle.has_busy_session();
        let ha = handle.chat_history();
        // The result can be visible before the host publishes the terminal phase.
        if idle
            && ha.question_statuses.first().is_some_and(|status| {
                status.phase == flowy_agent::QuestionTurnPhase::Completed
            })
            && ha.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("气温 24°C"))
            })
        {
            assert_eq!(ha.question_statuses.len(), 1);
            assert_eq!(ha.question_statuses[0].origin_key, origin_key_a);
            feed.update(cx, |feed, cx| {
                feed.sync_history(Some(rid_a.clone()), ha, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("chat-final-bubble").is_some());
            assert!(cx.debug_bounds("chat-ack-bubble").is_none());
            break;
        }
        assert!(Instant::now() < deadline_done, "timeout waiting A settle");
        std::thread::sleep(Duration::from_millis(5));
    }

    // 3) Reopen retains identical PublicReply + roles for both A and B.
    drop(cleanup);
    drop(handle);

    let reopened = flowy_agent::AgentHandle::with_config(root.clone(), cfg);
    reopened.select_session(&rid_b).unwrap();
    let hb_reopen = reopened.chat_history();
    assert!(
        hb_reopen
            .roles
            .contains(&flowy_agent::ChatLineRole::PublicReply)
    );
    assert_eq!(hb_reopen.question_statuses, Vec::new());

    reopened.select_session(&rid_a).unwrap();
    let ha_reopen = reopened.chat_history();
    assert_eq!(ha_reopen.question_statuses[0].origin_key, origin_key_a);
    assert!(
        ha_reopen
            .roles
            .contains(&flowy_agent::ChatLineRole::PublicReply)
    );

    // 4) Legacy fixture upgrade check (empty roles / no question_statuses).
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("legacy-v0".into()),
            ChatHistory {
                rows: vec![
                    user_line("旧历史问题"),
                    assistant_line("旧历史保留结论"),
                ],
                status: TurnStatus::Completed,
                ..ChatHistory::default()
            },
            cx,
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-final-bubble").is_some());

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

fn write_sse_tool_calls(
    sock: &mut std::net::TcpStream,
    calls: &[(&str, &str, serde_json::Value)],
) {
    use std::io::Write;
    let _ = write!(
        sock,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    let _ = sock.flush();
    for (idx, (id, name, args)) in calls.iter().enumerate() {
        let tc = serde_json::json!({
            "id": format!("tc-{idx}"),
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "m",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": if idx == 0 { Some("assistant") } else { None },
                    "tool_calls": [{
                        "index": idx,
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args.to_string(),
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let _ = write!(sock, "data: {tc}\n\n");
    }
    let fin = serde_json::json!({
        "id": "fin",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "m",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
    });
    let _ = write!(sock, "data: {fin}\n\ndata: [DONE]\n\n");
    let _ = sock.flush();
}

#[gpui::test]
fn s2_t0_repro_news_brief_two_followups_and_tool_failures(
    cx: &mut TestAppContext,
) {
    use std::net::TcpListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant};

    let stopped = Arc::new(AtomicBool::new(false));
    let w1_calls = Arc::new(AtomicUsize::new(0));
    let cls1_err = Arc::new(Mutex::new(None::<String>));
    let cls2_err = Arc::new(Mutex::new(None::<String>));
    let shared_art_id = Arc::new(Mutex::new(None::<String>));
    let t3_step = Arc::new(AtomicUsize::new(0));
    let w2_ran = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let st = Arc::clone(&stopped);
    let w1c = Arc::clone(&w1_calls);
    let c1 = Arc::clone(&cls1_err);
    let c2 = Arc::clone(&cls2_err);
    let sa = Arc::clone(&shared_art_id);
    let t3s = Arc::clone(&t3_step);
    let w2r = Arc::clone(&w2_ran);

    let srv = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let w1c = Arc::clone(&w1c);
            let c1 = Arc::clone(&c1);
            let c2 = Arc::clone(&c2);
            let sa = Arc::clone(&sa);
            let t3s = Arc::clone(&t3s);
            let w2r = Arc::clone(&w2r);
            std::thread::spawn(move || {
                let Some(req) = read_http_json_request(&mut sock) else {
                    return;
                };
                let (tools, is_router, last_user, has_tool_res) =
                    parse_mock_chat_req(&req);
                if tools.is_empty() {
                    write_sse_chunks(&mut sock, &["要闻检索"], 0);
                    return;
                }
                let msgs =
                    req["messages"].as_array().cloned().unwrap_or_default();
                let sys = msgs
                    .first()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let last_tool_text = has_tool_res
                    .then(|| {
                        latest_non_tail_message(&msgs)
                            .and_then(|m| m["content"].as_str())
                    })
                    .flatten()
                    .map(str::to_owned);

                if is_router {
                    if last_user == "检索今天要闻并整理简报" && !has_tool_res
                    {
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "f-t0-c1",
                                "dispatch_work",
                                serde_json::json!({
                                    "brief": "feed-news-brief",
                                    "mode": "read_write",
                                    "request_id": "req-feed-t0-1"
                                }),
                            )],
                        );
                        return;
                    }
                    if last_user.starts_with("[WorkEventBatch]") {
                        if last_user.contains("feed-unbound-ro-scan") {
                            write_sse_chunks(
                                &mut sock,
                                &["目录为空，无可用简报。"],
                                0,
                            );
                            return;
                        }
                        *c1.lock().unwrap() = Some(last_user);
                        write_sse_chunks(
                            &mut sock,
                            &["已记录临时笔记状态。"],
                            0,
                        );
                        return;
                    }
                    if last_user == "现在进展怎么样了？" {
                        if !has_tool_res {
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "f-t0-stat",
                                    "query_work_status",
                                    serde_json::json!({}),
                                )],
                            );
                            return;
                        }
                        write_sse_chunks(
                            &mut sock,
                            &["当前已写入临时笔记 _scratch_note.txt。"],
                            0,
                        );
                        return;
                    }
                    if last_user == "把刚才简报全文贴出来" {
                        let step = t3s.fetch_add(1, Ordering::SeqCst);
                        if step == 0 && !has_tool_res {
                            let target = sa
                                .lock()
                                .unwrap()
                                .clone()
                                .unwrap_or_else(|| "art-missing".into());
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "f-t0-bad-obj",
                                    "dispatch_work",
                                    serde_json::json!({
                                        "brief": "read-brief",
                                        "mode": "read_write",
                                        "target_object_ids": [target],
                                        "request_id": "req-feed-t0-bad"
                                    }),
                                )],
                            );
                            return;
                        }
                        if step == 1 {
                            *c2.lock().unwrap() = last_tool_text;
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "f-t0-ro-scan",
                                    "dispatch_work",
                                    serde_json::json!({
                                        "brief": "feed-unbound-ro-scan",
                                        "mode": "read_only",
                                        "request_id": "req-feed-t0-scan"
                                    }),
                                )],
                            );
                            return;
                        }
                        write_sse_chunks(
                            &mut sock,
                            &["未在空目录找到正式简报。"],
                            0,
                        );
                        return;
                    }
                    write_sse_chunks(&mut sock, &[""], 0);
                    return;
                }

                if last_user.contains("feed-news-brief")
                    || last_user.contains("Turn 20 reached")
                    || last_user.contains("Final turn: ")
                {
                    let idx = w1c.fetch_add(1, Ordering::SeqCst);
                    if idx == 0 {
                        let out_dir = mock_turn_output_dir(&msgs, sys);
                        let out = std::path::Path::new(out_dir)
                            .join("_scratch_note.txt")
                            .display()
                            .to_string();
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "fw1-write",
                                "write_file",
                                serde_json::json!({
                                    "path": out,
                                    "content": "todo: retry"
                                }),
                            )],
                        );
                        return;
                    }
                    if idx == 1 {
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "fw1-pub",
                                "publish_file",
                                serde_json::json!({
                                    "path": "_scratch_note.txt",
                                    "delivery_key": "k-feed-t0",
                                    "display_name": "_scratch_note.txt"
                                }),
                            )],
                        );
                        return;
                    }
                    // Advance committed_wal_seq periodically so the live
                    // zero-WAL-commit stall watchdog does not trip before
                    // exercising the 24-turn MAX_TOOL_TURNS_REACHED cap.
                    if idx == 9 || idx == 18 {
                        let out_dir = mock_turn_output_dir(&msgs, sys);
                        let out = std::path::Path::new(out_dir)
                            .join(format!("_scratch_progress_{idx}.txt"))
                            .display()
                            .to_string();
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                &format!("fw1-progress-{idx}"),
                                "write_file",
                                serde_json::json!({
                                    "path": out,
                                    "content": format!("step-{idx}")
                                }),
                            )],
                        );
                        return;
                    }
                    // Distinct patterns exercise the 24-turn MAX_TOOL_TURNS_REACHED cap rather than the identical-args CycleGuard.
                    write_sse_tool_calls(
                        &mut sock,
                        &[(
                            &format!("fw1-glob-{idx}"),
                            "glob",
                            serde_json::json!({ "pattern": format!("*_turn{idx}.md") }),
                        )],
                    );
                    return;
                }

                if last_user.contains("feed-unbound-ro-scan") {
                    if !has_tool_res {
                        w2r.store(true, Ordering::SeqCst);
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "fw2-glob",
                                "glob",
                                serde_json::json!({ "pattern": "*" }),
                            )],
                        );
                        return;
                    }
                    write_sse_chunks(&mut sock, &["目录为空。"], 0);
                    return;
                }

                write_sse_chunks(&mut sock, &["ok"], 0);
            });
        }
    });
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: Vec::new(),
        srv: Some(srv),
    };

    let root = crate::test_support::temp_test_path("flowy-feed-s2-t0-repro");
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
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some(rid.clone()), cx)
    });

    handle
        .submit_router_message(&rid, 64001, "检索今天要闻并整理简报")
        .unwrap();
    let dl1 = Instant::now() + feed_wait_secs(45);
    while handle.has_busy_session()
        || handle
            .child_works(&rid)
            .first()
            .is_none_or(|w| w.state != flowy_agent::ChildWorkState::Failed)
    {
        assert!(Instant::now() < dl1, "timeout waiting feed T0 turn 1");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(w1_calls.load(Ordering::SeqCst), 24);
    let works1 = handle.child_works(&rid);
    assert_eq!(works1.len(), 1);
    assert_eq!(works1[0].state, flowy_agent::ChildWorkState::Failed);
    assert!(
        works1[0].delivered_artifact_ids.is_empty(),
        "turn-cap truncation must not promote staged _scratch_note.txt"
    );
    assert!(
        cls1_err.lock().unwrap().is_none(),
        "single host-closed turn-cap worker must skip redundant WorkEventBatch round-trip"
    );
    *shared_art_id.lock().unwrap() = Some("art-scratch-stale".to_owned());

    handle
        .submit_router_message(&rid, 64002, "现在进展怎么样了？")
        .unwrap();
    let dl2 = Instant::now() + feed_wait_secs(6);
    while handle.has_busy_session()
        || !handle.session_lines(&rid).iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("_scratch_note.txt"))
        })
    {
        assert!(Instant::now() < dl2, "timeout waiting feed T0 follow-up 1");
        std::thread::sleep(Duration::from_millis(5));
    }

    handle
        .submit_router_message(&rid, 64003, "把刚才简报全文贴出来")
        .unwrap();
    let dl3 = Instant::now() + feed_wait_secs(8);
    while handle.has_busy_session()
        || cls2_err.lock().unwrap().is_none()
        || !w2_ran.load(Ordering::SeqCst)
        || handle.child_works(&rid).len() < 2
    {
        assert!(Instant::now() < dl3, "timeout waiting feed T0 follow-up 2");
        std::thread::sleep(Duration::from_millis(5));
    }

    let h = handle.chat_history();
    feed.update(cx, |feed, cx| {
        feed.sync_history(Some(rid.clone()), h.clone(), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let user_turns: Vec<&str> = h
        .rows
        .iter()
        .filter_map(|row| match row {
            ChatLine::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        user_turns,
        vec![
            "检索今天要闻并整理简报",
            "现在进展怎么样了？",
            "把刚才简报全文贴出来",
        ]
    );
    assert!(
        cls1_err.lock().unwrap().is_none(),
        "no spurious Turn 1 WorkEventBatch"
    );
    assert!(
        cls2_err
            .lock()
            .unwrap()
            .as_deref()
            .unwrap_or("")
            .contains("OBJECT_OWNERSHIP_DENIED")
    );

    drop(cleanup);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s2_t2c_multi_candidate_preview_cards_and_localized_paste_rendering(
    cx: &mut TestAppContext,
) {
    use std::net::TcpListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant};

    // Localized empty & truncated-open keys in zh-CN and en
    let mut i18n_zh = I18n::embedded("Flowy");
    i18n_zh.set_locale(flowy_i18n::Locale::ZhCn);
    assert_eq!(
        sanitize_user_facing_bubble("chat.no_full_text_available", &|k| {
            i18n_zh.t(k)
        }),
        "这次没有生成可用的简报，目前没有全文可贴。"
    );
    let trunc_zh = sanitize_user_facing_bubble(
        "chat.full_text_truncated_open_file:big_brief.md",
        &|k| i18n_zh.t(k),
    );
    assert!(trunc_zh.contains("big_brief.md") && !trunc_zh.contains("{name}"));

    let stopped = Arc::new(AtomicBool::new(false));
    let w1_step = Arc::new(AtomicUsize::new(0));
    let w2_step = Arc::new(AtomicUsize::new(0));
    let paste_mode = Arc::new(Mutex::new(None::<String>));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let st = Arc::clone(&stopped);
    let w1s = Arc::clone(&w1_step);
    let w2s = Arc::clone(&w2_step);
    let pm = Arc::clone(&paste_mode);

    let srv = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let w1s = Arc::clone(&w1s);
            let w2s = Arc::clone(&w2s);
            let pm = Arc::clone(&pm);
            std::thread::spawn(move || {
                let Some(req) = read_http_json_request(&mut sock) else {
                    return;
                };
                let (tools, is_router, last_user, has_tool_res) =
                    parse_mock_chat_req(&req);
                if tools.is_empty() {
                    write_sse_chunks(&mut sock, &["多份简报"], 0);
                    return;
                }
                let msgs =
                    req["messages"].as_array().cloned().unwrap_or_default();
                let sys = msgs
                    .first()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                let out_path = |name: &str| {
                    let out_dir = mock_turn_output_dir(&msgs, sys);
                    std::path::Path::new(out_dir)
                        .join(name)
                        .display()
                        .to_string()
                };
                let last_tool_text = has_tool_res
                    .then(|| {
                        latest_non_tail_message(&msgs)
                            .and_then(|m| m["content"].as_str())
                    })
                    .flatten()
                    .map(str::to_owned);

                if is_router {
                    if last_user == "生成早报" && !has_tool_res {
                        write_sse_tool_calls(
                            &mut sock,
                            &[
                                (
                                    "fc-m",
                                    "dispatch_work",
                                    serde_json::json!({
                                        "brief": "write morning.md",
                                        "expected_files": ["morning.md"],
                                        "mode": "read_write",
                                        "request_id": "req-fc-m"
                                    }),
                                ),
                                (
                                    "fc-e",
                                    "dispatch_work",
                                    serde_json::json!({
                                        "brief": "write evening.md",
                                        "expected_files": ["evening.md"],
                                        "mode": "read_write",
                                        "request_id": "req-fc-e"
                                    }),
                                ),
                            ],
                        );
                        return;
                    }
                    if last_user == "把刚才简报全文贴出来" {
                        if !has_tool_res {
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "fc-paste-cand",
                                    "query_work_status",
                                    serde_json::json!({
                                        "include_full_text": true
                                    }),
                                )],
                            );
                            return;
                        }
                        *pm.lock().unwrap() = last_tool_text;
                        write_sse_chunks(
                            &mut sock,
                            &["请选择要查看的快照。"],
                            0,
                        );
                        return;
                    }
                    write_sse_chunks(&mut sock, &[""], 0);
                    return;
                }

                if last_user.contains("morning.md") {
                    let n = w1s.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "wm-w",
                                "write_file",
                                serde_json::json!({
                                    "path": out_path("morning.md"),
                                    "content": "# 早报内容\n\n第一份"
                                }),
                            )],
                        );
                        return;
                    }
                    if n == 1 {
                        write_sse_tool_calls(
                            &mut sock,
                            &[(
                                "wm-p",
                                "publish_file",
                                serde_json::json!({
                                    "path": "morning.md",
                                    "delivery_key": "k-mc-m",
                                    "display_name": "morning.md"
                                }),
                            )],
                        );
                        return;
                    }
                    write_sse_chunks(&mut sock, &["早报已完成。"], 0);
                    return;
                }

                let n = w2s.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    write_sse_tool_calls(
                        &mut sock,
                        &[(
                            "we-w",
                            "write_file",
                            serde_json::json!({
                                "path": out_path("evening.md"),
                                "content": "# 晚报内容\n\n第二份"
                            }),
                        )],
                    );
                    return;
                }
                if n == 1 {
                    write_sse_tool_calls(
                        &mut sock,
                        &[(
                            "we-p",
                            "publish_file",
                            serde_json::json!({
                                "path": "evening.md",
                                "delivery_key": "k-mc-e",
                                "display_name": "evening.md"
                            }),
                        )],
                    );
                    return;
                }
                write_sse_chunks(&mut sock, &["晚报已完成。"], 0);
            });
        }
    });
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: Vec::new(),
        srv: Some(srv),
    };

    let root = crate::test_support::temp_test_path("flowy-feed-s2-t2c-multi");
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
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(flowy_i18n::Locale::ZhCn);
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, i18n, Some(rid.clone()), cx)
    });

    handle
        .submit_router_message(&rid, 67001, "生成早报")
        .unwrap();
    let dl1 = Instant::now() + feed_wait_secs(6);
    while handle.has_busy_session()
        || !handle
            .child_works(&rid)
            .iter()
            .any(|w| w.state == flowy_agent::ChildWorkState::Delivered)
    {
        assert!(Instant::now() < dl1);
        std::thread::sleep(Duration::from_millis(5));
    }

    handle
        .submit_router_message(&rid, 67002, "查看进度")
        .unwrap();
    let dl2 = Instant::now() + feed_wait_secs(6);
    while handle.has_busy_session()
        || handle
            .child_works(&rid)
            .iter()
            .filter(|w| w.state == flowy_agent::ChildWorkState::Delivered)
            .count()
            < 2
    {
        assert!(Instant::now() < dl2);
        std::thread::sleep(Duration::from_millis(5));
    }
    let works_before = handle.child_works(&rid);
    assert_eq!(
        works_before
            .iter()
            .flat_map(|w| &w.delivered_artifact_ids)
            .count(),
        2
    );

    handle
        .submit_router_message(&rid, 67003, "把刚才简报全文贴出来")
        .unwrap();
    let dl3 = Instant::now() + feed_wait_secs(6);
    while handle.has_busy_session() || paste_mode.lock().unwrap().is_none() {
        assert!(Instant::now() < dl3);
        std::thread::sleep(Duration::from_millis(5));
    }
    let pm_json: serde_json::Value =
        serde_json::from_str(paste_mode.lock().unwrap().as_deref().unwrap())
            .unwrap();
    assert_eq!(pm_json["delivery_mode"], "preview_cards");
    assert_eq!(pm_json["candidate_count"], 2);

    let history = handle.chat_history();
    let t3_pos = history
        .rows
        .iter()
        .position(|r| matches!(r, ChatLine::User { text, .. } if text == "把刚才简报全文贴出来"))
        .unwrap();
    let t3_cards: Vec<String> = history.rows[t3_pos + 1..]
        .iter()
        .filter_map(|r| match r {
            ChatLine::Artifact { artifact_id } => Some(artifact_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        t3_cards.len(),
        2,
        "Turn 3 multi-candidate prompt must project BOTH preview cards directly under Turn 3: {t3_cards:?}"
    );
    assert_eq!(handle.root_pending_cards(&rid), Vec::new());

    // Populate LibraryItems on ChatFeed and click BOTH preview cards in Turn 3 directly!
    let store =
        flowy_agent::ArtifactStore::open(root.join("artifacts")).unwrap();
    let items: Vec<crate::library::LibraryItem> = store
        .list()
        .unwrap()
        .into_iter()
        .map(|rec| crate::library::LibraryItem {
            id: rec.manifest.receipt.artifact_id,
            title: rec.manifest.receipt.display_name,
            original_name: rec.manifest.original_basename,
            description: String::new(),
            category: crate::library::Category::default(),
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: Some(rec.manifest.receipt.size_bytes),
            extension: "md".into(),
            media_type: rec.manifest.receipt.media_type,
            delivered_at_ms: rec.manifest.receipt.created_at_ms,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: rec.manifest.receipt.session_id,
            source_title: String::new(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: crate::library::ArtifactAvailability::Available,
            override_used: false,
        })
        .collect();
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_c = Arc::clone(&events);
    let _sub = cx.update(|_, app| {
        app.subscribe(&feed, move |_, event: &ArtifactAction, _| {
            ev_c.lock().unwrap().push(event.clone());
        })
    });
    feed.update(cx, |feed, cx| {
        feed.set_artifacts(items, cx);
        feed.sync_history(Some(rid.clone()), history.clone(), cx);
    });
    // Scroll Turn 3 into view and click each candidate preview card directly.
    feed.update(cx, |feed, _| {
        let last_row = feed.lines.len().saturating_sub(1);
        feed.list.scroll_to(gpui::ListOffset {
            item_ix: last_row.saturating_sub(2),
            offset_in_item: px(0.),
        });
    });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    for aid in &t3_cards {
        let sel: &'static str =
            Box::leak(format!("chat-artifact-preview-{aid}").into_boxed_str());
        let b = cx
            .debug_bounds(sel)
            .expect("candidate card preview control rendered");
        cx.simulate_click(b.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }
    let clicked: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            ArtifactAction::Preview(id) => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(clicked, t3_cards);
    assert_eq!(handle.child_works(&rid).len(), 2);

    drop(cleanup);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s2_t3a_auto_announce_and_recovered_tool_errors_never_flash_alert_in_zh_and_en(
    cx: &mut TestAppContext,
) {
    use flowy_agent::ChatLineRole;
    use std::net::TcpListener;
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant};

    let stopped = Arc::new(AtomicBool::new(false));
    let worker_step = Arc::new(AtomicUsize::new(0));
    let router_err_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let router_err_reached = Arc::new(AtomicBool::new(false));
    let obs_ann_err = Arc::new(Mutex::new(None::<String>));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let st = Arc::clone(&stopped);
    let ws = Arc::clone(&worker_step);
    let rg = Arc::clone(&router_err_gate);
    let rr = Arc::clone(&router_err_reached);
    let oa = Arc::clone(&obs_ann_err);

    let srv = std::thread::spawn(move || {
        while !st.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let ws = Arc::clone(&ws);
            let rg = Arc::clone(&rg);
            let rr = Arc::clone(&rr);
            let oa = Arc::clone(&oa);
            std::thread::spawn(move || {
                let Some(req) = read_http_json_request(&mut sock) else {
                    return;
                };
                let (tools, is_router, last_user, has_tool_res) =
                    parse_mock_chat_req(&req);
                if tools.is_empty() {
                    write_sse_chunks(&mut sock, &["排障会话"], 0);
                    return;
                }
                let msgs =
                    req["messages"].as_array().cloned().unwrap_or_default();
                let last_tool_text = has_tool_res
                    .then(|| {
                        latest_non_tail_message(&msgs)
                            .and_then(|m| m["content"].as_str())
                    })
                    .flatten()
                    .map(str::to_owned);

                if is_router {
                    if last_user.contains("[WorkEventBatch]") {
                        if !has_tool_res {
                            // Auto-announce tries a forbidden tool once; observer must keep this out of ChatHistory.
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "ann-bad-tool",
                                    "dispatch_work",
                                    serde_json::json!({
                                        "brief": "should-fail-internal",
                                        "mode": "read_only"
                                    }),
                                )],
                            );
                            return;
                        }
                        *oa.lock().unwrap() = last_tool_text;
                        write_sse_chunks(&mut sock, &["已整理完成。"], 0);
                        return;
                    }
                    if last_user == "查一下日报并核对结果" {
                        if !has_tool_res {
                            write_sse_tool_calls(
                                &mut sock,
                                &[
                                    (
                                        "t3a-dispatch-1",
                                        "dispatch_work",
                                        serde_json::json!({
                                            "brief": "scan workspace a",
                                            "mode": "read_only",
                                            "request_id": "req-t3a-1a"
                                        }),
                                    ),
                                    (
                                        "t3a-dispatch-2",
                                        "dispatch_work",
                                        serde_json::json!({
                                            "brief": "scan workspace b",
                                            "mode": "read_only",
                                            "request_id": "req-t3a-1b"
                                        }),
                                    ),
                                ],
                            );
                            return;
                        }
                        write_sse_chunks(&mut sock, &[""], 0);
                        return;
                    }
                    if last_user == "查一下空目录并恢复给出结论" {
                        if !has_tool_res {
                            write_sse_tool_calls(
                                &mut sock,
                                &[(
                                    "t3a-bad-call",
                                    "nonexistent_t3a_scan",
                                    serde_json::json!({"path": "C:\\Users\\demo\\sessions\\workspaces\\w-123"}),
                                )],
                            );
                            return;
                        }
                        // Gate AFTER the first tool error and BEFORE the recovery answer so we test LIVE UI.
                        rr.store(true, Ordering::SeqCst);
                        let (lock, cv) = &*rg;
                        drop(
                            cv.wait_while(lock.lock().unwrap(), |open| !*open)
                                .unwrap(),
                        );
                        write_sse_chunks(
                            &mut sock,
                            &["已完成复核：目录中暂无需要处理的文件。"],
                            0,
                        );
                        return;
                    }
                    write_sse_chunks(&mut sock, &["收到。"], 0);
                    return;
                }

                // First worker call tries a missing tool once, then both settle cleanly.
                let step = ws.fetch_add(1, Ordering::SeqCst);
                if step == 0 {
                    write_sse_tool_calls(
                        &mut sock,
                        &[(
                            "wk-bad",
                            "nonexistent_worker_tool",
                            serde_json::json!({}),
                        )],
                    );
                    return;
                }
                if last_user.contains("scan workspace a") {
                    write_sse_chunks(
                        &mut sock,
                        &["工作区 A 复核无异常，已生成汇总。"],
                        0,
                    );
                } else {
                    write_sse_chunks(
                        &mut sock,
                        &["工作区 B 复核无异常，已生成汇总。"],
                        0,
                    );
                }
            });
        }
    });
    let cleanup = S2MockCleanup {
        stopped: Arc::clone(&stopped),
        gates: vec![Arc::clone(&router_err_gate)],
        srv: Some(srv),
    };

    let root = crate::test_support::temp_test_path("flowy-feed-s2-t3a");
    let _ = std::fs::remove_dir_all(&root);
    let cfg = flowy_agent::LlmConfig {
        api_key: Some("tok".into()),
        provider: "openai".into(),
        model: "m".into(),
        base_url: format!("http://{addr}/v1"),
        ..flowy_agent::LlmConfig::default()
    };
    let handle =
        flowy_agent::AgentHandle::with_config(root.clone(), cfg.clone());
    handle.set_autonomous_drain(true);
    let rid = handle.create_router_session().unwrap();

    // 1) Turn 1: worker settles and triggers [WorkEventBatch] which tries a forbidden tool error.
    handle
        .submit_router_message(&rid, 71001, "查一下日报并核对结果")
        .unwrap();
    let dl1 = Instant::now() + feed_wait_secs(6);
    while handle.has_busy_session() || obs_ann_err.lock().unwrap().is_none() {
        assert!(Instant::now() < dl1);
        std::thread::sleep(Duration::from_millis(5));
    }
    let ann_err_raw = obs_ann_err.lock().unwrap().clone().unwrap_or_default();
    assert!(
        !ann_err_raw.is_empty(),
        "auto-announce received an internal tool error that observer must hide: {ann_err_raw}"
    );
    let h1 = handle.chat_history();
    let dispatch_count = h1
        .rows
        .iter()
        .filter(|x| matches!(x, ChatLine::ToolCall { name, .. } if name == "dispatch_work"))
        .count();
    assert_eq!(
        dispatch_count, 2,
        "only Turn 1 user dispatches (2) may appear; auto-announce attempt must not leak: {:?}",
        h1.rows
    );
    assert!(
        !h1.rows.iter().any(|r| matches!(
            r,
            ChatLine::ToolResult { text, is_error: true, .. } if text.contains("should-fail-internal") || text.contains("UNKNOWN_TOOL")
        )),
        "auto-announce internal tool error must not leak into ChatHistory: {:?}",
        h1.rows
    );

    // 2) Turn 2: LIVE snapshot after a Router tool error before recovery final text arrives.
    handle
        .submit_router_message(&rid, 71002, "查一下空目录并恢复给出结论")
        .unwrap();
    let dl_gate = Instant::now() + feed_wait_secs(6);
    while !router_err_reached.load(Ordering::SeqCst) {
        assert!(Instant::now() < dl_gate);
        std::thread::sleep(Duration::from_millis(5));
    }
    let live_history = handle.chat_history();
    let t2_start = live_history
        .rows
        .iter()
        .position(|r| matches!(r, ChatLine::User { text, .. } if text == "查一下空目录并恢复给出结论"))
        .expect("Turn 2 user prompt in live history");
    let live_err_idx = (t2_start + 1..live_history.rows.len())
        .find(|&ix| {
            matches!(
                live_history.rows[ix],
                ChatLine::ToolResult { is_error: true, .. }
            )
        })
        .expect("Turn 2 live ToolResult error present");
    assert_eq!(
        live_history.roles[live_err_idx],
        ChatLineRole::Process,
        "Router tool error must be classified as Process even mid-turn"
    );

    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let (feed, view_cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
            let mut feed =
                ChatFeed::new(ui, i18n.clone(), Some(rid.clone()), cx);
            feed.sync_history(Some(rid.clone()), live_history.clone(), cx);
            feed
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            view_cx.debug_bounds("chat-tool-error-alert").is_none(),
            "live recovered/Router tool error must never flash red Role::Alert ({locale:?})"
        );
        // Release and check SETTLED + EXPANDED FOLD.
        if locale == flowy_i18n::Locale::ZhCn {
            let (lock, cv) = &*router_err_gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
            let dl_settle = Instant::now() + feed_wait_secs(6);
            while handle.has_busy_session() {
                assert!(Instant::now() < dl_settle);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let settled_history = handle.chat_history();
        let settled_err_idx = (t2_start + 1..settled_history.rows.len())
            .find(|&ix| {
                matches!(
                    settled_history.rows[ix],
                    ChatLine::ToolResult { is_error: true, .. }
                )
            })
            .expect("settled ToolResult error present");
        assert_eq!(
            settled_history.roles[settled_err_idx],
            ChatLineRole::Process
        );

        feed.update(view_cx, |feed, cx| {
            feed.sync_history(Some(rid.clone()), settled_history.clone(), cx);
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            view_cx.debug_bounds("chat-tool-error-alert").is_none(),
            "settled collapsed turn must have zero red Role::Alert ({locale:?})"
        );
        let fold_keys: Vec<usize> = feed.read_with(view_cx, |feed, _| {
            feed.projection.folds.values().map(|f| f.key).collect()
        });
        feed.update(view_cx, |feed, cx| {
            for fk in fold_keys {
                feed.set_turn_expanded(fk, true, cx);
            }
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            view_cx.debug_bounds("chat-tool-error-alert").is_none(),
            "expanded process fold must keep recovered tool errors neutral without Role::Alert ({locale:?})"
        );

        // 3) RECOVER-AFTER-ERROR where ToolResult { is_error: true } (Process) is the VERY FIRST process row (marker)!
        let first_err_recovery = ChatHistory {
            rows: vec![
                user_line("retry flow"),
                ChatLine::ToolResult {
                    call_id: String::new(),
                    text: "UNKNOWN_TOOL: dispatch_work at C:\\Users\\demo\\sessions\\workspaces\\w-123".into(),
                    is_error: true,
                },
                assistant_line("Done after recovery."),
            ],
            roles: vec![
                ChatLineRole::User,
                ChatLineRole::Process,
                ChatLineRole::PublicReply,
            ],
            status: TurnStatus::Completed,
            ..ChatHistory::default()
        };
        feed.update(view_cx, |feed, cx| {
            feed.sync_history(Some("first-err".into()), first_err_recovery, cx);
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(view_cx.debug_bounds("chat-tool-error-alert").is_none());
        let first_fold_key = feed.read_with(view_cx, |feed, _| {
            feed.projection
                .folds
                .values()
                .next()
                .expect("fold present on recovered first-row error")
                .key
        });
        feed.update(view_cx, |feed, cx| {
            feed.set_turn_expanded(first_fold_key, true, cx);
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            view_cx.debug_bounds("chat-tool-error-alert").is_none(),
            "first-row marker ToolResult error must still avoid Role::Alert when expanded ({locale:?})"
        );

        // 4) Single localized terminal Status + safe generic error redaction (NO Role::Alert).
        let status_only = ChatHistory {
            rows: vec![
                user_line("status check"),
                ChatLine::Status {
                    text: "chat.error_turn_limit_reached".into(),
                },
                ChatLine::Status {
                    text: "UNKNOWN_TOOL: dispatch_work at C:\\Users\\alice\\sessions\\workspaces\\w-9".into(),
                },
            ],
            roles: vec![
                ChatLineRole::User,
                ChatLineRole::HostFact,
                ChatLineRole::HostFact,
            ],
            status: TurnStatus::Error {
                message: "chat.error_turn_limit_reached".into(),
            },
            ..ChatHistory::default()
        };
        feed.update(view_cx, |feed, cx| {
            feed.sync_history(Some("status-only".into()), status_only, cx);
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(view_cx.debug_bounds("chat-status-row").is_some());
        assert!(view_cx.debug_bounds("chat-tool-error-alert").is_none());

        // 5) Legacy history (empty roles) standalone unrecovered error preserves red Role::Alert compatibility.
        let legacy_fatal = ChatHistory {
            rows: vec![
                user_line("legacy call"),
                ChatLine::ToolResult {
                    call_id: String::new(),
                    text: "network unreachable".into(),
                    is_error: true,
                },
            ],
            roles: Vec::new(),
            status: TurnStatus::Error {
                message: "network unreachable".into(),
            },
            ..ChatHistory::default()
        };
        feed.update(view_cx, |feed, cx| {
            feed.sync_history(Some("legacy-fatal".into()), legacy_fatal, cx);
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            view_cx.debug_bounds("chat-tool-error-alert").is_some(),
            "legacy unfolded fatal error keeps Role::Alert compatibility ({locale:?})"
        );
    }

    // 6) REOPEN from disk: fresh AgentHandle + fresh ChatFeed renders identically with zero red banners.
    drop(handle);
    let reopened = flowy_agent::AgentHandle::with_config(root.clone(), cfg);
    reopened.select_session(&rid).unwrap();
    let reopened_history = reopened.chat_history();
    assert!(
        !reopened_history.rows.iter().any(|r| matches!(
            r,
            ChatLine::ToolResult { text, is_error: true, .. } if text.contains("should-fail-internal")
        )),
        "reopened history stays free of [WorkEventBatch] internal errors"
    );
    let (_, reopen_cx) = cx.add_window_view(|_, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(flowy_i18n::Locale::En);
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed = ChatFeed::new(ui, i18n, Some(rid.clone()), cx);
        feed.sync_history(Some(rid.clone()), reopened_history, cx);
        feed
    });
    reopen_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(reopen_cx.debug_bounds("chat-tool-error-alert").is_none());

    drop(cleanup);
    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s2_t3a_colloquial_process_and_preserved_reply_surface_zh_and_en(
    cx: &mut TestAppContext,
) {
    use flowy_agent::ChatLineRole;
    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let t = |k: &str| i18n.t(k);

        // Internal tool names & empty-dir / sandbox scans collapse to colloquial localized copy.
        for tool in ["glob", "list_dir", "find_files", "query_work_status"] {
            assert_eq!(
                crate::pending_card::public_tool_stage_key(tool),
                Some("chat.progress_searching_workspace")
            );
            let seg = crate::pending_card::sanitize_public_progress_segment(
                &format!("{tool}: sessions/workspaces/w-111/*.md"),
                &t,
            )
            .expect("localized progress stage");
            assert_eq!(seg, i18n.t("chat.progress_searching_workspace"));
            assert!(!seg.contains("w-111") && !seg.contains(tool));
        }

        for cmd in [
            "powershell: Get-ChildItem C:\\Users\\demo\\sessions\\workspaces\\w-42",
            "bash: ls /tmp/sessions/workspaces/w-42",
        ] {
            let seg =
                crate::pending_card::sanitize_public_progress_segment(cmd, &t)
                    .expect("command maps cleanly");
            assert_eq!(seg, i18n.t("chat.progress_running_task"));
            assert!(!seg.to_ascii_lowercase().contains("powershell"));
            assert!(!seg.to_ascii_lowercase().contains("bash"));
            assert!(!seg.contains("w-42") && !seg.contains("C:\\Users\\demo"));
        }

        assert_eq!(
            crate::pending_card::public_tool_stage_key("web_fetch"),
            Some("chat.progress_fetching_web")
        );
        assert_eq!(
            crate::pending_card::sanitize_public_progress_segment(
                "web_fetch: https://example.com",
                &t,
            )
            .as_deref(),
            Some(i18n.t("chat.progress_fetching_web").as_str())
        );
        let writing_hb = flowy_agent::BranchHeartbeat {
            current_action: "writing".into(),
            ..flowy_agent::BranchHeartbeat::default()
        };
        assert_eq!(
            crate::pending_card::localize_heartbeat_action(&writing_hb, &t)
                .as_deref(),
            Some(i18n.t("chat.status_running").as_str())
        );

        assert_eq!(
            crate::pending_card::sanitize_public_progress_segment(
                "manage_work",
                &t
            )
            .as_deref(),
            Some(i18n.t("chat.bg_task_running").as_str())
        );

        // Internal errors redact to safe localized generic copy without internal tokens/paths.
        for raw_err in [
            "UNKNOWN_TOOL: dispatch_work",
            "OBJECT_OWNERSHIP_DENIED: art-42",
            "ARTIFACT_NOT_ACCESSIBLE: art-42",
            "ARTIFACT_READ_DISALLOWED",
            "INVALID_ARGS: missing expected_files",
            "permission denied reading C:\\Users\\demo\\secret.txt",
            "sandbox rejected /tmp/probe.sh",
        ] {
            let safe =
                crate::pending_card::sanitize_public_error_summary(raw_err, &t);
            assert_eq!(
                safe,
                i18n.t("chat.error_retry_generic"),
                "[{locale:?}] {raw_err}"
            );
            assert!(
                !safe.contains("UNKNOWN_TOOL")
                    && !safe.contains("OBJECT_OWNERSHIP_DENIED")
            );
            assert!(!safe.contains("C:\\Users") && !safe.contains("/tmp/"));
        }

        // Preserve fenced code, filenames, URLs, verification & artifact cards alongside folded process.
        let reply = "已更新 `daily_brief.md`，来源 https://news.example.com/2026 。\n```bash\ncargo test -p flowy-studio\n```";
        let scrubbed = crate::feed::sanitize_user_facing_bubble(reply, &t);
        assert!(scrubbed.contains("daily_brief.md"));
        assert!(scrubbed.contains("https://news.example.com/2026"));
        assert!(scrubbed.contains("cargo test -p flowy-studio"));

        let sample_issues = vec![flowy_agent::VerificationIssue {
            code: "ANCHOR_MISSING".into(),
            field: "S0-title".into(),
        }];
        let rows = vec![
            user_line("整理今日要闻"),
            ChatLine::ToolCall {
                name: "glob".into(),
                target: "sessions/workspaces/w-42/*.md".into(),
                call_id: "c-glob".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "UNKNOWN_TOOL: glob at C:\\Users\\demo".into(),
                is_error: true,
            },
            ChatLine::ToolCall {
                name: "bash".into(),
                target: "ls /tmp/empty".into(),
                call_id: "c-bash".into(),
                running: false,
            },
            assistant_line(reply),
            ChatLine::Artifact {
                artifact_id: "art-t3a".into(),
            },
            ChatLine::Verification {
                report_id: "report-t3a".into(),
                artifact_path: "daily_brief.md".into(),
                artifact_hash: "deadbeef".into(),
                ok: false,
                issues: sample_issues,
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some("w-42".into()),
            },
        ];
        let roles = vec![
            ChatLineRole::User,
            ChatLineRole::Process,
            ChatLineRole::Process,
            ChatLineRole::Process,
            ChatLineRole::PublicReply,
            ChatLineRole::HostFact,
            ChatLineRole::HostFact,
        ];
        let (feed, view_cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
            let mut feed =
                ChatFeed::new(ui, i18n.clone(), Some("surface".into()), cx);
            feed.set_artifacts(
                vec![crate::library::LibraryItem {
                    id: "art-t3a".into(),
                    title: "daily_brief.md".into(),
                    original_name: "daily_brief.md".into(),
                    description: String::new(),
                    category: crate::library::Category::default(),
                    date: String::new(),
                    time: String::new(),
                    pending: false,
                    preview: None,
                    size_bytes: Some(128),
                    extension: "md".into(),
                    media_type: Some("text/markdown".into()),
                    delivered_at_ms: 1,
                    delivered_date: String::new(),
                    delivered_time: String::new(),
                    source_session_id: "w-42".into(),
                    source_title: String::new(),
                    source_deleted: false,
                    source_unavailable: false,
                    favorite: false,
                    availability:
                        crate::library::ArtifactAvailability::Available,
                    override_used: false,
                }],
                cx,
            );
            feed.sync_history(
                Some("surface".into()),
                ChatHistory {
                    rows,
                    roles,
                    status: TurnStatus::Completed,
                    ..ChatHistory::default()
                },
                cx,
            );
            feed
        });
        let fold_key = feed.read_with(view_cx, |feed, _| {
            feed.projection.folds.values().next().unwrap().key
        });
        feed.update(view_cx, |feed, cx| {
            feed.set_turn_expanded(fold_key, true, cx);
            feed.list.scroll_to(gpui::ListOffset {
                item_ix: 5,
                offset_in_item: px(0.),
            });
        });
        view_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(view_cx.debug_bounds("chat-tool-error-alert").is_none());
        assert!(view_cx.debug_bounds("chat-turn-fold").is_some());
        assert!(view_cx.debug_bounds("chat-final-bubble").is_some());
        assert!(
            view_cx
                .debug_bounds("chat-artifact-preview-art-t3a")
                .is_some()
        );
        assert!(view_cx.debug_bounds("chat-verification-card").is_some());
    }
}

#[gpui::test]
fn feed_error_alert_fold_verify_and_working_indicator_emit_inspect_and_copy_redacted(
    cx: &mut TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let inspect_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (feed, vcx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut feed =
            ChatFeed::new(ui, i18n.clone(), Some("inspect-feed".into()), cx);
        feed.sync_history(
            Some("inspect-feed".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: vec![
                    user_line("Run diagnostic check"),
                    ChatLine::ToolCall {
                        name: "read_file".into(),
                        target: "pricing.md".into(),
                        call_id: "call-fold-1".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        call_id: String::new(),
                        text: "loaded pricing".into(),
                        is_error: false,
                    },
                    ChatLine::ToolCall {
                        name: "shell_exec".into(),
                        target: "curl api".into(),
                        call_id: "call-err-2".into(),
                        running: false,
                    },
                    ChatLine::ToolResult {
                        call_id: String::new(),
                        text: "exit 124 Bearer sk-live-feedsecret999".into(),
                        is_error: true,
                    },
                    ChatLine::Verification {
                        report_id: "rep-fail-9".into(),
                        artifact_path: "/work/report.md".into(),
                        artifact_hash: "abcdef123456".into(),
                        ok: false,
                        issues: vec![flowy_agent::VerificationIssue {
                            code: "missing_total".into(),
                            field: "Sheet1!A1".into(),
                        }],
                        semantic_hint: None,
                        override_used: false,
                        provenance_warnings: Vec::new(),
                        source_session_id: None,
                    },
                    assistant_line("Done with issues."),
                ],
                roles: vec![
                    flowy_agent::ChatLineRole::User,
                    flowy_agent::ChatLineRole::Process,
                    flowy_agent::ChatLineRole::Process,
                    flowy_agent::ChatLineRole::HostFact,
                    flowy_agent::ChatLineRole::HostFact,
                    flowy_agent::ChatLineRole::HostFact,
                    flowy_agent::ChatLineRole::PublicReply,
                ],
                streaming: None,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
            },
            cx,
        );
        feed
    });
    let sink = inspect_events.clone();
    let _sub = vcx.update(|_, cx| {
        cx.subscribe(&feed, move |_, req: &crate::ports::InspectRequest, _| {
            sink.lock().unwrap().push(req.clone());
        })
    });
    vcx.simulate_resize(gpui::size(px(800.), px(900.)));
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Red tool-error alert copies redacted error and emits InspectRequest.
    let copy_btn = vcx
        .debug_bounds("chat-tool-error-copy")
        .expect("chat-tool-error-copy rendered");
    vcx.simulate_click(copy_btn.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    let copied = vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("tool error copied");
    assert!(copied.contains("[REDACTED]"), "{copied}");
    assert!(!copied.contains("sk-live-feedsecret999"), "{copied}");

    let inspect_err_btn = vcx
        .debug_bounds("chat-tool-error-inspect")
        .expect("chat-tool-error-inspect rendered");
    vcx.simulate_click(inspect_err_btn.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    // The summary only toggles inline details.
    assert!(vcx.debug_bounds("chat-turn-fold").is_some());
    assert!(vcx.debug_bounds("chat-turn-fold-inspect").is_none());

    // 3. Failed verification card inspect button emits VerificationReport("rep-fail-9").
    let verify_inspect_btn = vcx
        .debug_bounds("chat-verify-inspect")
        .expect("chat-verify-inspect rendered");
    vcx.simulate_click(verify_inspect_btn.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    let emitted = inspect_events.lock().unwrap().clone();
    assert_eq!(
        emitted,
        vec![
            crate::ports::InspectRequest::Diagnostics {
                session_id: None,
                sub_view: crate::ports::DiagnosticsSubView::Calls,
                filter: Some(crate::ports::TraceFilter::WarnAndError),
                focus: Some(crate::ports::InspectFocus::ToolCallId(
                    "call-err-2".into(),
                )),
            },
            crate::ports::InspectRequest::Diagnostics {
                session_id: None,
                sub_view: crate::ports::DiagnosticsSubView::Calls,
                filter: Some(crate::ports::TraceFilter::WarnAndError),
                focus: Some(crate::ports::InspectFocus::VerificationReport(
                    "rep-fail-9".into(),
                ),),
            },
        ]
    );

    // 4. WorkingIndicator renders CopyError + InspectError alongside RetryDelivery.
    let wi_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (indicator, wcx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut ind = WorkingIndicator::new(ui, cx);
        ind.set_label("Delivery failed".into(), true, true, cx);
        ind.set_retry(true, "Retry".into(), cx);
        ind.set_error_actions(
            "Copy error".into(),
            "Copied".into(),
            "Details".into(),
            cx,
        );
        ind
    });
    let wi_sink = wi_events.clone();
    let _wsub = wcx.update(|_, cx| {
        cx.subscribe(&indicator, move |_, ev: &WorkingIndicatorEvent, _| {
            wi_sink.lock().unwrap().push(ev.clone());
        })
    });
    wcx.simulate_resize(gpui::size(px(640.), px(120.)));
    wcx.update(|window, cx| window.draw(cx).clear(cx));

    let wi_copy = wcx
        .debug_bounds("chat-working-copy-error")
        .expect("working copy-error button");
    let wi_inspect = wcx
        .debug_bounds("chat-working-inspect-error")
        .expect("working inspect-error button");
    wcx.simulate_click(wi_copy.center(), gpui::Modifiers::none());
    wcx.simulate_click(wi_inspect.center(), gpui::Modifiers::none());
    wcx.run_until_parked();
    assert_eq!(
        wi_events.lock().unwrap().as_slice(),
        &[
            WorkingIndicatorEvent::CopyError,
            WorkingIndicatorEvent::InspectError,
        ]
    );
}

#[derive(Default)]
struct FeedEvents {
    chips: Vec<crate::context_chips::ContextChipAction>,
    previews: Vec<String>,
    notices: Vec<&'static str>,
    quotes: Vec<QuoteMessage>,
}

fn draw_feed(vcx: &mut gpui::VisualTestContext) {
    vcx.update(|w, cx| w.draw(cx).clear(cx));
}

fn click_sel(vcx: &mut gpui::VisualTestContext, sel: &'static str) {
    let b = vcx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("missing {sel}"));
    vcx.simulate_click(b.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
}

fn mount_test_feed<'a>(
    cx: &'a mut TestAppContext,
    sid: &str,
    i18n: I18n,
    dark: bool,
    rows: Vec<ChatLine>,
) -> (
    gpui::Entity<ChatFeed>,
    &'a mut gpui::VisualTestContext,
    std::rc::Rc<std::cell::RefCell<FeedEvents>>,
) {
    use std::{cell::RefCell, rc::Rc};
    let roles = rows
        .iter()
        .map(|r| match r {
            ChatLine::User { .. } => flowy_agent::ChatLineRole::User,
            _ => flowy_agent::ChatLineRole::PublicReply,
        })
        .collect();
    let sid = sid.to_owned();
    let (feed, vcx) = cx.add_window_view(move |_, cx| {
        let mut f = ChatFeed::new(
            UiContext::new(theme::ThemeOptions::default(), dark, cx),
            i18n,
            Some(sid.clone()),
            cx,
        );
        f.sync_history(
            Some(sid),
            ChatHistory {
                rows,
                roles,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
            },
            cx,
        );
        f
    });
    let ev = Rc::new(RefCell::new(FeedEvents::default()));
    vcx.update(|_, cx| {
        let (c, p, n, q) = (
            Rc::clone(&ev),
            Rc::clone(&ev),
            Rc::clone(&ev),
            Rc::clone(&ev),
        );
        cx.subscribe(&feed, move |_, e: &BubbleChipActivated, _| {
            c.borrow_mut().chips.push(e.0.clone());
        })
        .detach();
        cx.subscribe(&feed, move |_, e: &PreviewLocalFile, _| {
            p.borrow_mut().previews.push(e.0.path.clone());
        })
        .detach();
        cx.subscribe(&feed, move |_, e: &FeedNotice, _| {
            n.borrow_mut().notices.push(e.0);
        })
        .detach();
        cx.subscribe(&feed, move |_, e: &QuoteMessage, _| {
            q.borrow_mut().quotes.push(e.clone());
        })
        .detach();
    });
    (feed, vcx, ev)
}

#[gpui::test]
fn rich_and_legacy_user_bubbles_render_chips_thumbnails_and_q3a_quote(
    cx: &mut TestAppContext,
) {
    use crate::context_chips::ContextChipAction as A;
    use flowy_agent::{
        AttachmentReference as Att, ContextReference as CR, SkillInvocationRef,
    };
    use gpui_kit::test::TestQueryExt as _;

    cx.update(gpui_kit::base::init);
    // 1. Legacy user bubble without submission renders cleanly and re-quotes body.
    let (_, lvcx, lev) = mount_test_feed(
        cx,
        "legacy",
        I18n::embedded("Flowy"),
        false,
        vec![ChatLine::User {
            text: "> \u{275d} Flowy: Prior answer\n\nLegacy follow-up".into(),
            message_id: None,
            submission: None,
        }],
    );
    draw_feed(lvcx);
    for s in [
        "chat-user-bubble",
        "chat-user-quote-preview",
        "chat-user-body",
    ] {
        assert!(lvcx.debug_bounds(s).is_some(), "{s}");
    }
    assert!(lvcx.debug_bounds("chat-user-context-chips").is_none());
    click_sel(lvcx, "chat-user-quote");
    assert_eq!(
        lev.borrow().quotes.as_slice(),
        &[QuoteMessage::from_active_quote(
            crate::quote::ActiveQuote::plain(
                crate::quote::QuoteRole::User,
                "Legacy follow-up"
            )
        )]
    );

    // 2. Rich user bubble: canonical temp dir (Windows RUNNER~1 safe), dual locale + Light/Dark.
    let raw = crate::test_support::temp_test_path("feed-rich");
    let _ = std::fs::remove_dir_all(&raw);
    std::fs::create_dir_all(&raw).expect("temp dir");
    let temp =
        crate::ports::resolve_safe_local_dir(&raw).expect("canon temp dir");
    let [hero, svg, missing, notes, snip] = [
        "hero.png",
        "diagram.svg",
        "deleted.png",
        "notes.md",
        "snippet.txt",
    ]
    .map(|f| temp.join(f));
    image::RgbaImage::from_pixel(24, 18, image::Rgba([36, 128, 210, 255]))
        .save(&hero)
        .expect("png");
    std::fs::write(&svg, "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"/>").expect("svg");
    std::fs::write(&notes, "# Notes\n").expect("notes");
    std::fs::write(&snip, "line 1\nline 2\n").expect("snip");

    let att = |path, mime: &str, name: &str, byte_len, staged| Att {
        path,
        mime: mime.into(),
        display_name: name.into(),
        byte_len,
        staged,
    };
    let sub = flowy_agent::PromptSubmission {
        text: "/skill:flowy/code-review Please review layout".into(),
        display_text: Some("/Code Review Please review layout".into()),
        skills: vec![SkillInvocationRef {
            skill_id: "flowy/code-review".into(),
            display_label: "Code Review".into(),
        }],
        references: vec![
            CR::WorkspaceFile {
                path: temp.join("src/header.rs"),
                display_label: Some("header.rs".into()),
                is_dir: false,
            },
            CR::DeliverableArtifact {
                artifact_id: "art-77".into(),
                display_name: Some("brief.pdf".into()),
            },
            CR::ConversationThread {
                session_id: "sess-prev".into(),
                title: Some("Earlier".into()),
            },
            CR::ExternalUrl {
                url: "https://example.com/spec".into(),
                display_label: Some("Spec".into()),
            },
            CR::PastedSnippet {
                staging_id: "s1".into(),
                staged_path: Some(snip),
                byte_len: 14,
                line_count: 2,
                preview: Some("line 1".into()),
            },
            CR::PastedSnippet {
                staging_id: "s2".into(),
                staged_path: None,
                byte_len: 30,
                line_count: 4,
                preview: None,
            },
            CR::ConnectorResource {
                connector_id: "drive".into(),
                resource_id: "d1".into(),
                display_label: Some("Drive".into()),
            },
        ],
        attachments: vec![
            att(hero.clone(), "image/png", "hero.png", 512, true),
            att(svg, "image/svg+xml", "diagram.svg", 128, false),
            att(missing, "image/png", "deleted.png", 256, false),
            att(notes, "text/markdown", "notes.md", 120, false),
        ],
        quote: None,
    };

    for (locale, dark, img_p, file_p) in [
        (flowy_i18n::Locale::En, false, "3 images", "1 file(s)"),
        (flowy_i18n::Locale::ZhCn, true, "3 张图片", "1 个文件"),
    ] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let (feed, vcx, ev) = mount_test_feed(
            cx,
            "rich-user",
            i18n,
            dark,
            vec![ChatLine::User {
                text: sub.text.clone(),
                message_id: Some("msg-rich-1".into()),
                submission: Some(Box::new(sub.clone())),
            }],
        );
        assert_eq!(feed.read_with(vcx, |f, _| f.row_ids[0]), 0);
        for _ in 0..10 {
            draw_feed(vcx);
            vcx.run_until_parked();
        }
        draw_feed(vcx);

        let bb = vcx.debug_bounds("chat-user-bubble").expect("bubble");
        for s in [
            "chat-user-context-chips",
            "chat-user-media-0-grid",
            "chat-user-attachments",
        ] {
            assert!(vcx.debug_bounds(s).is_some(), "{s}");
        }
        vcx.update(|w, _| {
            let btns: Vec<_> = w
                .find_all_by_role(gpui::Role::Button)
                .into_iter()
                .filter(|el| {
                    let b = el.bounds();
                    b.left() >= bb.left() - px(1.)
                        && b.right() <= bb.right() + px(1.)
                        && b.top() >= bb.top() - px(1.)
                        && b.bottom() <= bb.bottom() + px(1.)
                })
                .collect();
            assert_eq!(btns.len(), 10);
            let nested = btns.iter().enumerate().any(|(i, a)| {
                let ab = a.bounds();
                btns.iter().enumerate().any(|(j, b)| {
                    let b = b.bounds();
                    i != j
                        && ab.left() <= b.left()
                        && ab.right() >= b.right()
                        && ab.top() <= b.top()
                        && ab.bottom() >= b.bottom()
                })
            });
            assert!(!nested, "nested Role::Button inside user bubble");
        });

        for s in [
            "chat-user-chip-0",
            "chat-user-chip-2",
            "chat-user-chip-5",
            "chat-user-chip-6",
        ] {
            click_sel(vcx, s);
        }
        {
            let e = ev.borrow();
            assert!(
                e.chips
                    .contains(&A::InspectSkill("flowy/code-review".into()))
            );
            assert!(e.chips.contains(&A::PreviewArtifact("art-77".into())));
            assert_eq!(
                e.notices.as_slice(),
                &["chat.pasted_snippet_unavailable"]
            );
        }

        ev.borrow_mut().previews.clear();
        for s in [
            "chat-user-media-0-tile-0",
            "chat-user-media-0-tile-1",
            "chat-user-media-0-tile-2",
            "chat-user-attachment-0",
        ] {
            click_sel(vcx, s);
        }
        let got = ev.borrow().previews.clone();
        assert_eq!(got.len(), 3, "{got:?}");
        for exp in ["hero.png", "diagram.svg", "notes.md"] {
            assert!(got.iter().any(|p| p.ends_with(exp)), "{exp}");
        }
        assert!(!got.iter().any(|p| p.ends_with("deleted.png")));

        click_sel(vcx, "chat-user-copy");
        assert_eq!(
            vcx.update(|_, cx| cx.read_from_clipboard())
                .and_then(|i| i.text())
                .as_deref(),
            Some("Please review layout")
        );

        click_sel(vcx, "chat-user-quote");
        let qm = {
            let e = ev.borrow();
            assert_eq!(e.quotes.len(), 1);
            e.quotes[0].clone()
        };
        assert_eq!(
            (qm.role, qm.text.as_str()),
            (crate::quote::QuoteRole::User, "Please review layout")
        );
        assert_eq!(
            (qm.source_message_id.as_deref(), qm.preview_image.as_deref()),
            (Some("msg-rich-1"), Some(hero.as_path()))
        );
        let sum = qm.attachment_summary.as_deref().expect("sum");
        assert!(
            sum.contains(img_p)
                && sum.contains(file_p)
                && !sum.contains("chat.")
                && !sum.contains('{')
        );

        let wire = crate::quote::ActiveQuote {
            role: qm.role,
            excerpt: qm.text,
            source_message_id: qm.source_message_id,
            attachment_summary: qm.attachment_summary.clone(),
            preview_image: qm.preview_image,
        }
        .to_prompt_quote();
        assert_eq!(
            (
                wire.source_message_id.as_deref(),
                wire.preview_image.as_deref(),
                wire.attachment_summary.as_deref()
            ),
            (Some("msg-rich-1"), Some(hero.as_path()), Some(sum))
        );
    }
    let _ = std::fs::remove_dir_all(&temp);
}

#[gpui::test]
fn clicking_quote_preview_jumps_highlights_by_id_legacy_fallback_and_reduced_motion(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    for locale in [flowy_i18n::Locale::En, flowy_i18n::Locale::ZhCn] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        for k in [
            "chat.attachment_missing",
            "chat.pasted_snippet_unavailable",
            "chat.quote_image_one",
            "chat.quote_jump",
        ] {
            let v = i18n.t(k);
            assert!(!v.is_empty() && !v.contains("chat.") && !v.contains('{'));
        }
        let m = i18n.tf("chat.quote_images_count", &[("n", "3")]);
        assert!(m.contains('3') && !m.contains("chat.") && !m.contains('{'));
    }

    let (feed, vcx, _) = mount_test_feed(
        cx,
        "quote-jump",
        I18n::embedded("Flowy"),
        false,
        vec![
            ChatLine::User {
                text: "First budget question".into(),
                message_id: Some("msg-u1".into()),
                submission: None,
            },
            ChatLine::Assistant {
                text: "Budget report is ready".into(),
                message_id: Some("msg-a1".into()),
            },
            ChatLine::User {
                text: "Follow-up".into(),
                message_id: Some("msg-u2".into()),
                submission: Some(Box::new(flowy_agent::PromptSubmission {
                    text: "Follow-up".into(),
                    display_text: None,
                    skills: Vec::new(),
                    references: Vec::new(),
                    attachments: Vec::new(),
                    quote: Some(flowy_agent::PromptQuote {
                        role: flowy_agent::PromptQuoteRole::User,
                        excerpt: "First budget question".into(),
                        source_message_id: Some("msg-u1".into()),
                        attachment_summary: Some("1 image".into()),
                        preview_image: None,
                    }),
                })),
            },
        ],
    );
    draw_feed(vcx);
    let (row0, row1) = feed.read_with(vcx, |f, _| (f.row_ids[0], f.row_ids[1]));
    assert!(vcx.debug_bounds("chat-user-quote-summary").is_some());
    click_sel(vcx, "chat-user-quote-preview");
    draw_feed(vcx);
    assert_eq!(
        feed.read_with(vcx, |f, _| f.highlighted_quote_row_id()),
        Some(row0)
    );
    assert!(vcx.debug_bounds("chat-quote-highlight-target").is_some());

    feed.update(vcx, |f, cx| {
        let mut h = f.history.clone();
        h.rows.push(ChatLine::User {
            text: "> \u{275d} Flowy: Budget report is ready\n\nLegacy".into(),
            message_id: None,
            submission: None,
        });
        h.roles.push(flowy_agent::ChatLineRole::User);
        f.sync_history(Some("quote-jump".into()), h, cx);
    });
    let row3 = feed.read_with(vcx, |f, _| f.row_ids[3]);
    assert!(feed.update(vcx, |f, cx| f.focus_quoted_message(
        Some(row3),
        None,
        "Budget report is ready",
        cx
    )));
    assert_eq!(
        feed.read_with(vcx, |f, _| f.highlighted_quote_row_id()),
        Some(row1)
    );

    vcx.update(|w, cx| {
        cx.set_reduce_motion(true);
        theme::install_scrollbar_motion(cx, theme::MotionPolicy::Reduced);
        for _ in 0..8 {
            if w.simulate_next_frame(cx) == 0 {
                break;
            }
        }
        w.draw(cx).clear(cx);
    });
    assert!(feed.update(vcx, |f, cx| {
        assert_eq!(f.effective_motion_policy(cx), theme::MotionPolicy::Reduced);
        f.focus_quoted_message(None, Some("msg-u1"), "", cx)
    }));
    draw_feed(vcx);
    assert!(vcx.debug_bounds("chat-quote-highlight-target").is_some());
    assert_eq!(vcx.update(gpui::Window::simulate_next_frame), 0);

    vcx.executor().advance_clock(
        crate::motion::COPY_FEEDBACK + std::time::Duration::from_millis(50),
    );
    vcx.run_until_parked();
    draw_feed(vcx);
    assert_eq!(
        feed.read_with(vcx, |f, _| f.highlighted_quote_row_id()),
        None
    );
    assert!(vcx.debug_bounds("chat-quote-highlight-target").is_none());
}

#[gpui::test]
fn automation_result_card_collapses_expands_retries_and_falls_back_for_legacy(
    cx: &mut TestAppContext,
) {
    use flowy_agent::{AutomationResultMetadata, AutomationRunOutcome};

    cx.update(gpui_kit::base::init);
    let mut zh = I18n::embedded("Flowy");
    zh.set_locale(flowy_i18n::Locale::ZhCn);

    // 1. Succeeded structured card: default collapsed -> click toggle expands
    //    markdown body, copy button, and read-only prompt -> click collapses.
    let (ok_feed, ok_vcx, _) = mount_test_feed(
        cx,
        "auto-card-ok",
        zh.clone(),
        false,
        vec![ChatLine::AutomationResult {
            text: "Daily digest **summary** line".into(),
            meta: Some(Box::new(AutomationResultMetadata {
                automation_id: "auto-ok-1".into(),
                run_id: "run-ok-1".into(),
                title: "每日简报".into(),
                outcome: AutomationRunOutcome::Succeeded,
                started_at_ms: Some(1_760_000_000_000),
                duration_secs: Some(14),
                prompt: "汇总昨日重点进展".into(),
                full_body: None,
            })),
        }],
    );
    draw_feed(ok_vcx);
    assert!(ok_vcx.debug_bounds("chat-auto-card").is_some());
    assert!(
        ok_vcx.debug_bounds("chat-auto-expanded").is_none(),
        "structured automation result card must default to collapsed"
    );
    assert!(
        ok_vcx.debug_bounds("chat-auto-retry").is_none(),
        "succeeded automation result card must not render retry button"
    );

    let settle_feed = |vcx: &mut gpui::VisualTestContext| {
        draw_feed(vcx);
        vcx.executor().advance_clock(
            crate::motion::AUTO_HEIGHT + std::time::Duration::from_millis(50),
        );
        vcx.run_until_parked();
        for _ in 0..4 {
            vcx.update(|w, cx| {
                w.simulate_next_frame(cx);
                w.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };

    click_sel(ok_vcx, "chat-auto-toggle");
    settle_feed(ok_vcx);
    assert!(
        ok_vcx.debug_bounds("chat-auto-expanded").is_some(),
        "clicking toggle must expand automation result card"
    );
    assert!(ok_vcx.debug_bounds("chat-auto-prompt").is_some());
    click_sel(ok_vcx, "chat-auto-copy");
    let copied = ok_vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("Daily digest **summary** line"));

    click_sel(ok_vcx, "chat-auto-toggle");
    settle_feed(ok_vcx);
    assert!(
        ok_vcx.debug_bounds("chat-auto-expanded").is_none(),
        "clicking toggle again must collapse automation result card"
    );
    let _ = ok_feed;

    // 2. Failed card: collapsed row exposes 1-click Retry button and emits
    //    both IDs from that exact result without expanding the card.
    let (fail_feed, fail_vcx, _) = mount_test_feed(
        cx,
        "auto-card-fail",
        zh.clone(),
        true,
        vec![ChatLine::AutomationResult {
            text: "Gateway 503".into(),
            meta: Some(Box::new(AutomationResultMetadata {
                automation_id: "auto-fail-42".into(),
                run_id: "run-fail-42".into(),
                title: "监控巡检".into(),
                outcome: AutomationRunOutcome::Failed,
                started_at_ms: Some(1_760_000_100_000),
                duration_secs: Some(3),
                prompt: "检查服务健康".into(),
                full_body: None,
            })),
        }],
    );
    let retried = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let retried_sink = std::rc::Rc::clone(&retried);
    fail_vcx.update(|_, cx| {
        cx.subscribe(&fail_feed, move |_, e: &RetryAutomation, _| {
            retried_sink.borrow_mut().push(e.clone());
        })
        .detach();
    });
    draw_feed(fail_vcx);
    assert!(fail_vcx.debug_bounds("chat-auto-card-failed").is_some());
    assert!(fail_vcx.debug_bounds("chat-auto-expanded").is_none());
    click_sel(fail_vcx, "chat-auto-retry");
    draw_feed(fail_vcx);
    assert_eq!(
        retried.borrow().as_slice(),
        &[RetryAutomation {
            automation_id: "auto-fail-42".into(),
            run_id: "run-fail-42".into(),
        }]
    );
    assert!(
        fail_vcx.debug_bounds("chat-auto-expanded").is_none(),
        "clicking inline Retry must not accidentally toggle card expansion"
    );
    // Expanding the failed card must sanitize raw Gateway 503 into localized
    // network retry copy in both the expanded view and clipboard copy payload.
    click_sel(fail_vcx, "chat-auto-toggle");
    settle_feed(fail_vcx);
    assert!(fail_vcx.debug_bounds("chat-auto-expanded").is_some());
    click_sel(fail_vcx, "chat-auto-copy");
    let copied_fail = fail_vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(copied_fail, zh.t("chat.error_retry_network"));
    assert!(
        !copied_fail.contains("503"),
        "failed card copy payload must not expose raw HTTP status: {copied_fail}"
    );

    // 3. Interrupted empty-body card exposes Retry and uses localized fallback
    //    when expanded; legacy `meta: None` falls back to standard assistant row.
    let (_, legacy_vcx, _) = mount_test_feed(
        cx,
        "auto-card-legacy",
        zh,
        false,
        vec![
            ChatLine::AutomationResult {
                text: String::new(),
                meta: Some(Box::new(AutomationResultMetadata {
                    automation_id: "auto-int-1".into(),
                    run_id: "run-int-1".into(),
                    title: "中断任务".into(),
                    outcome: AutomationRunOutcome::Interrupted,
                    started_at_ms: Some(1_760_000_200_000),
                    duration_secs: Some(8),
                    prompt: String::new(),
                    full_body: None,
                })),
            },
            ChatLine::AutomationResult {
                text: "Legacy plain automation output".into(),
                meta: None,
            },
        ],
    );
    draw_feed(legacy_vcx);
    assert!(legacy_vcx.debug_bounds("chat-auto-card-failed").is_some());
    assert!(legacy_vcx.debug_bounds("chat-auto-retry").is_some());
    assert!(
        legacy_vcx.debug_bounds("chat-final-bubble").is_some(),
        "legacy meta: None automation result must fall back to assistant_row"
    );
    click_sel(legacy_vcx, "chat-auto-toggle");
    settle_feed(legacy_vcx);
    click_sel(legacy_vcx, "chat-auto-copy");
    let copied_int = legacy_vcx
        .read_from_clipboard()
        .and_then(|item| item.text());
    assert_eq!(copied_int.as_deref(), Some("运行在完成前已中断"));
}

#[gpui::test]
fn automation_result_card_redacts_secrets_internal_codes_and_preserves_untitled_headings(
    cx: &mut TestAppContext,
) {
    use flowy_agent::{AutomationResultMetadata, AutomationRunOutcome};

    cx.update(gpui_kit::base::init);
    let mut zh = I18n::embedded("Flowy");
    zh.set_locale(flowy_i18n::Locale::ZhCn);
    let t = |k: &str| zh.t(k);

    let settle_feed = |vcx: &mut gpui::VisualTestContext| {
        draw_feed(vcx);
        vcx.executor().advance_clock(
            crate::motion::AUTO_HEIGHT + std::time::Duration::from_millis(50),
        );
        vcx.run_until_parked();
        for _ in 0..4 {
            vcx.update(|w, cx| {
                w.simulate_next_frame(cx);
                w.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };

    let make_meta =
        |title: &str, outcome: AutomationRunOutcome| AutomationResultMetadata {
            automation_id: "auto-sec-1".into(),
            run_id: "run-sec-1".into(),
            title: title.into(),
            outcome,
            started_at_ms: Some(1_760_000_300_000),
            duration_secs: Some(4),
            prompt: "拉取接口状态".into(),
            full_body: None,
        };

    // 1. Live expanded Failed card with raw Bearer secret redacts in both the
    //    rendered body helper and the live Copy clipboard payload.
    let secret_raw = "Upstream rejected: Authorization: Bearer sk-secret-123";
    let secret_meta = make_meta("接口巡检", AutomationRunOutcome::Failed);
    let rendered_secret =
        automation_card::resolve_card_body(secret_raw, &secret_meta, &t);
    assert!(
        rendered_secret.contains("Bearer [REDACTED]")
            && !rendered_secret.contains("sk-secret-123"),
        "rendered failed card body must redact Bearer secret: {rendered_secret}"
    );
    let (_, secret_vcx, _) = mount_test_feed(
        cx,
        "auto-card-secret",
        zh.clone(),
        false,
        vec![ChatLine::AutomationResult {
            text: secret_raw.into(),
            meta: Some(Box::new(secret_meta)),
        }],
    );
    draw_feed(secret_vcx);
    click_sel(secret_vcx, "chat-auto-toggle");
    settle_feed(secret_vcx);
    assert!(secret_vcx.debug_bounds("chat-auto-expanded").is_some());
    click_sel(secret_vcx, "chat-auto-copy");
    let copied_secret = secret_vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        copied_secret.contains("Bearer [REDACTED]")
            && !copied_secret.contains("sk-secret-123"),
        "failed card copy payload must redact Bearer secret: {copied_secret}"
    );

    // 2. Live expanded Failed card with internal code ROUTER_NOT_FOUND maps to
    //    localized generic retry copy and never leaks internal error codes.
    let router_meta = make_meta("路由巡检", AutomationRunOutcome::Failed);
    let rendered_router = automation_card::resolve_card_body(
        "ROUTER_NOT_FOUND",
        &router_meta,
        &t,
    );
    assert_eq!(rendered_router, zh.t("chat.error_retry_generic"));
    assert!(!rendered_router.contains("ROUTER_NOT_FOUND"));
    let (_, router_vcx, _) = mount_test_feed(
        cx,
        "auto-card-router-err",
        zh.clone(),
        true,
        vec![ChatLine::AutomationResult {
            text: "ROUTER_NOT_FOUND".into(),
            meta: Some(Box::new(router_meta)),
        }],
    );
    draw_feed(router_vcx);
    click_sel(router_vcx, "chat-auto-toggle");
    settle_feed(router_vcx);
    assert!(router_vcx.debug_bounds("chat-auto-expanded").is_some());
    click_sel(router_vcx, "chat-auto-copy");
    let copied_router = router_vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(copied_router, zh.t("chat.error_retry_generic"));
    assert!(!copied_router.contains("ROUTER_NOT_FOUND"));

    // 3. Additional hostile checks: internal strings, host paths, straddling
    //    >2048-byte secret token redaction before clipping, non-fallback
    //    Interrupted secrets, and empty-title Markdown heading preservation.
    let fail_meta = make_meta("巡检", AutomationRunOutcome::Failed);
    for raw in [
        "the work failed",
        "the run's work was removed",
        "agent unavailable",
        "engine unavailable",
        "Failed reading C:\\Users\\alice\\secret.txt",
    ] {
        let out = automation_card::resolve_card_body(raw, &fail_meta, &t);
        assert_eq!(
            out,
            zh.t("chat.error_retry_generic"),
            "raw error `{raw}` must map to localized generic error, got `{out}`"
        );
    }

    let straddling =
        format!("{} Bearer sk-straddle-secret-987654", "a".repeat(2040));
    let redacted_long =
        automation_card::resolve_card_body(&straddling, &fail_meta, &t);
    assert!(
        !redacted_long.contains("sk-straddle"),
        "secret straddling trace byte limit must be redacted before clipping: {redacted_long}"
    );

    let int_meta = make_meta("中断任务", AutomationRunOutcome::Interrupted);
    let int_out = automation_card::resolve_card_body(
        "Stopped while calling Authorization: Bearer sk-int-secret-777",
        &int_meta,
        &t,
    );
    assert!(
        int_out.contains("Bearer [REDACTED]")
            && !int_out.contains("sk-int-secret-777"),
        "non-fallback Interrupted body must redact secrets: {int_out}"
    );

    assert_eq!(
        automation_card::resolve_card_body("", &int_meta, &t),
        zh.t("notifications.automation_interrupted"),
        "empty Interrupted body must resolve directly from typed meta.outcome"
    );

    for outcome in [
        AutomationRunOutcome::Partial,
        AutomationRunOutcome::ScheduleExpired,
    ] {
        let meta = make_meta("Trial", outcome);
        assert_eq!(
            automation_card::resolve_card_body("Saved 1 of 2", &meta, &t),
            "Saved 1 of 2"
        );
    }
    let partial_meta = make_meta("Trial", AutomationRunOutcome::Partial);
    assert_eq!(
        automation_card::resolve_card_body("", &partial_meta, &t),
        zh.t("chat.status_partial")
    );

    let untitled_meta = make_meta("", AutomationRunOutcome::Succeeded);
    let markdown_with_heading = "**Weekly Highlights**\n\nAll metrics green.";
    assert_eq!(
        automation_card::resolve_card_body(
            markdown_with_heading,
            &untitled_meta,
            &t,
        ),
        markdown_with_heading,
        "Succeeded card must preserve ordinary bold Markdown heading untouched"
    );
    let titled_meta = make_meta("Daily Brief", AutomationRunOutcome::Succeeded);
    let titled_markdown = "**Daily Brief**\n\nAll metrics green.";
    assert_eq!(
        automation_card::resolve_card_body(titled_markdown, &titled_meta, &t),
        titled_markdown,
        "Succeeded card must not strip ordinary bold Markdown headings matching the title"
    );
}

#[gpui::test]
fn verify_card_localizes_advisory_provenance_warnings_without_raw_tags(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    for (locale, expected_missing, expected_sample, forbidden_err) in [
        (
            flowy_i18n::Locale::ZhCn,
            "部分数据来源未确认",
            "包含示例数据",
            "源文件核验失败，已阻止交付",
        ),
        (
            flowy_i18n::Locale::En,
            "Some data sources are unconfirmed",
            "Contains sample data",
            "Source file verification failed. Delivery blocked",
        ),
    ] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let (feed, vcx, _) = mount_test_feed(
            cx,
            "verify-prov-warn",
            i18n,
            true,
            vec![ChatLine::Verification {
                report_id: "rep-prov-1".into(),
                artifact_path: "q4_deck.pptx".into(),
                artifact_hash: "1234567890abcdef".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: vec!["provenance_missing".into()],
                source_session_id: None,
            }],
        );
        draw_feed(vcx);
        assert!(
            vcx.debug_bounds("chat-verify-provenance-warn").is_some(),
            "advisory provenance warning row must render ({locale:?})"
        );

        vcx.read_entity(&feed, |feed, _| {
            let missing_label = feed.format_provenance_warning_label(&[
                "provenance_missing".to_owned(),
            ]);
            assert_eq!(missing_label, expected_missing);
            assert!(!missing_label.contains("provenance_missing"));
            assert!(!missing_label.contains(forbidden_err));
            assert_eq!(feed.t("verify.provenance_invalid"), forbidden_err);
            let sample = flowy_agent::SAMPLE_DATA_NOTICE.to_owned();
            assert_eq!(
                feed.format_provenance_warning_label(std::slice::from_ref(
                    &sample
                )),
                expected_sample
            );
            let mixed = feed.format_provenance_warning_label(&[
                sample,
                "model_recall:Revenue".into(),
            ]);
            assert_eq!(
                mixed,
                format!("{expected_sample} · {expected_missing}: Revenue")
            );

            let field_label = feed.format_provenance_warning_label(&[
                "model_recall:revenue_q4".to_owned(),
                "unattributed_fetched:Bearer sk-live-provsecret999".to_owned(),
            ]);
            assert!(
                field_label.starts_with(expected_missing),
                "unexpected prefix: {field_label}"
            );
            assert!(field_label.contains("revenue_q4"), "{field_label}");
            assert!(!field_label.contains("model_recall"), "{field_label}");
            assert!(
                !field_label.contains("unattributed_fetched"),
                "{field_label}"
            );
            assert!(
                !field_label.contains("sk-live-provsecret999"),
                "secret must be redacted: {field_label}"
            );
            assert!(field_label.contains("[REDACTED]"), "{field_label}");
        });
    }
}

#[gpui::test]
fn dm22_save_as_memory_h1_row_reuse_eviction_and_session_switch(
    cx: &mut TestAppContext,
) {
    use std::{cell::RefCell, rc::Rc};

    cx.update(gpui_kit::base::init);
    let make_history = |rows: Vec<ChatLine>| ChatHistory {
        roles: rows
            .iter()
            .map(|r| match r {
                ChatLine::User { .. } => flowy_agent::ChatLineRole::User,
                _ => flowy_agent::ChatLineRole::PublicReply,
            })
            .collect(),
        rows,
        status: TurnStatus::Completed,
        ..ChatHistory::default()
    };
    let user = |text: &str, id: Option<&str>| ChatLine::User {
        text: text.to_owned(),
        message_id: id.map(str::to_owned),
        submission: None,
    };

    let (feed, vcx, _) = mount_test_feed(
        cx,
        "s-a",
        I18n::embedded("Flowy"),
        false,
        vec![user("继续", Some("u-1"))],
    );
    let saves: Rc<RefCell<Vec<Option<String>>>> =
        Rc::new(RefCell::new(Vec::new()));
    let saves_sub = Rc::clone(&saves);
    vcx.update(|_, cx| {
        cx.subscribe(&feed, move |_, ev: &SaveMessageAsMemory, _| {
            saves_sub.borrow_mut().push(ev.0.clone());
        })
        .detach();
    });

    // 1. Initial user row emits u-1.
    draw_feed(vcx);
    let rid_u1 = feed.read_with(vcx, |f, _| f.test_row_ids()[0]);
    click_sel(vcx, "chat-save-memory");
    assert_eq!(
        saves.borrow_mut().drain(..).collect::<Vec<_>>(),
        vec![Some("u-1".to_owned())]
    );

    // 2. Identical text with different message_id u-2 gets a fresh row_id and emits u-2.
    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-a".to_owned()),
            make_history(vec![user("继续", Some("u-2"))]),
            cx,
        );
    });
    draw_feed(vcx);
    let rid_u2 = feed.read_with(vcx, |f, _| f.test_row_ids()[0]);
    assert_ne!(
        rid_u2, rid_u1,
        "same text different ID must not share row_id"
    );
    click_sel(vcx, "chat-save-memory");
    assert_eq!(
        saves.borrow_mut().drain(..).collect::<Vec<_>>(),
        vec![Some("u-2".to_owned())]
    );

    // 3. In-place row_id reuse: None -> Some("u-3") must emit u-3 (never stale None).
    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-a".to_owned()),
            make_history(vec![user("继续", None)]),
            cx,
        );
    });
    draw_feed(vcx);
    let rid_none = feed.read_with(vcx, |f, _| f.test_row_ids()[0]);
    click_sel(vcx, "chat-save-memory");
    assert_eq!(saves.borrow_mut().drain(..).collect::<Vec<_>>(), vec![None]);

    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-a".to_owned()),
            make_history(vec![user("继续", Some("u-3"))]),
            cx,
        );
    });
    draw_feed(vcx);
    assert_eq!(
        feed.read_with(vcx, |f, _| f.test_row_ids()[0]),
        rid_none,
        "None -> Some(u-3) should reuse row_id in place"
    );
    click_sel(vcx, "chat-save-memory");
    assert_eq!(
        saves.borrow_mut().drain(..).collect::<Vec<_>>(),
        vec![Some("u-3".to_owned())]
    );

    // 4. Off-page eviction removes the button; revisiting u-1 restores exact u-1 emission.
    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-a".to_owned()),
            make_history(vec![ChatLine::Assistant {
                text: "reply-only".to_owned(),
                message_id: Some("a-9".to_owned()),
            }]),
            cx,
        );
    });
    draw_feed(vcx);
    assert!(vcx.debug_bounds("chat-save-memory").is_none());

    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-a".to_owned()),
            make_history(vec![user("继续", Some("u-1"))]),
            cx,
        );
    });
    draw_feed(vcx);
    let rid_revisit = feed.read_with(vcx, |f, _| f.test_row_ids()[0]);
    click_sel(vcx, "chat-save-memory");
    assert_eq!(
        saves.borrow_mut().drain(..).collect::<Vec<_>>(),
        vec![Some("u-1".to_owned())]
    );

    // 5. Session switch s-a -> s-b with identical text allocates fresh row_id and emits u-b.
    feed.update(vcx, |f, cx| {
        f.sync_history(
            Some("s-b".to_owned()),
            make_history(vec![user("继续", Some("u-b"))]),
            cx,
        );
    });
    draw_feed(vcx);
    assert_ne!(feed.read_with(vcx, |f, _| f.test_row_ids()[0]), rid_revisit);
    click_sel(vcx, "chat-save-memory");
    assert_eq!(
        saves.borrow_mut().drain(..).collect::<Vec<_>>(),
        vec![Some("u-b".to_owned())]
    );
}

#[gpui::test]
fn composer_redraw_reuses_feed_until_content_or_bounds_change(
    cx: &mut TestAppContext,
) {
    struct Host {
        ui: UiContext,
        feed: gpui::Entity<ChatFeed>,
        draft: String,
        height: gpui::Pixels,
    }
    impl Render for Host {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(crate::chat::chat_feed(self.feed.clone()))
                .child(
                    div()
                        .debug_selector(|| "test-composer".to_owned())
                        .flex_none()
                        .h(self.height)
                        .child(theme::tooltip_trigger(
                            "draft-tip",
                            div()
                                .id("draft")
                                .debug_selector(|| "draft-trigger".to_owned())
                                .size(px(30.))
                                .child(self.draft.clone()),
                            "Draft",
                            &self.ui,
                            window,
                            cx,
                            false,
                        )),
                )
        }
    }
    let (host, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let feed = cx.new(|cx| {
            let mut feed = ChatFeed::new(
                ui.clone(),
                I18n::embedded("Flowy"),
                Some("chat".into()),
                cx,
            );
            feed.sync_rows(
                Some("chat".into()),
                vec![assistant_line("Hello **world**")],
                cx,
            );
            feed
        });
        Host {
            ui,
            feed,
            draft: String::new(),
            height: px(36.),
        }
    });
    let feed = cx.read_entity(&host, |h, _| h.feed.clone());
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|w, c| w.draw(c).clear(c));
        cx.read_entity(&feed, |f, _| f.rendered)
    };
    draw(cx);
    let composer = cx.debug_bounds("test-composer").unwrap();
    cx.simulate_mouse_move(composer.center(), None, gpui::Modifiers::none());
    draw(cx);
    let initial = draw(cx);
    assert!(initial > 0);
    let draft = cx.debug_bounds("draft-trigger").unwrap();
    cx.simulate_mouse_move(draft.center(), None, gpui::Modifiers::none());
    assert_eq!(draw(cx), initial, "hover must reuse the cached feed");
    cx.simulate_mouse_move(composer.center(), None, gpui::Modifiers::none());
    assert_eq!(draw(cx), initial, "leaving must reuse the cached feed");
    for _ in 0..5 {
        host.update(cx, |h, c| {
            h.draft.push('a');
            c.notify();
        });
        assert_eq!(draw(cx), initial);
    }
    feed.update(cx, |f, c| {
        f.sync_rows(
            Some("chat".into()),
            vec![assistant_line("Hello **world**!")],
            c,
        );
    });
    let updated = draw(cx);
    assert!(updated > initial);
    host.update(cx, |h, c| {
        h.height = px(72.);
        c.notify();
    });
    assert!(draw(cx) > updated);
    feed.update(cx, |f, c| {
        f.sync_rows(
            Some("chat".into()),
            (0..100).map(|i| user_line(format!("Row {i}"))).collect(),
            c,
        );
        f.jump_to_latest(c);
    });
    for height in [96., 180.] {
        host.update(cx, |h, c| {
            h.height = px(height);
            c.notify();
        });
        draw(cx);
        let edge = cx.debug_bounds("test-composer").unwrap().top();
        let viewport = cx.read_entity(&feed, |f, _| f.list.viewport_bounds());
        assert_eq!(viewport.bottom(), edge);
        assert!(cx.debug_bounds("chat-user-bubble").unwrap().bottom() < edge);
    }
    feed.update(cx, |f, c| {
        let mut rows: Vec<_> =
            (0..100).map(|i| user_line(format!("Row {i}"))).collect();
        rows.extend([
            ChatLine::Tool {
                text: "done".into(),
            },
            assistant_line("Finished"),
        ]);
        f.sync_history(
            Some("chat".into()),
            ChatHistory {
                rows,
                status: TurnStatus::Completed,
                ..ChatHistory::default()
            },
            c,
        );
        f.jump_to_latest(c);
    });
    for height in [96., 180.] {
        host.update(cx, |h, c| {
            h.height = px(height);
            c.notify();
        });
        draw(cx);
        let edge = cx.debug_bounds("test-composer").unwrap().top();
        let steps = cx.debug_bounds("chat-turn-fold").unwrap();
        assert!(steps.bottom() <= edge - px(12.));
    }
    feed.update(cx, |f, c| {
        f.list.scroll_to(ListOffset {
            item_ix: 20,
            offset_in_item: px(0.),
        });
        c.notify();
    });
    for height in [96., 180.] {
        host.update(cx, |h, c| {
            h.height = px(height);
            c.notify();
        });
        draw(cx);
        let edge = cx.debug_bounds("test-composer").unwrap().top();
        let jump = cx.debug_bounds("chat-jump-latest-pill").unwrap();
        assert_eq!(edge - jump.bottom(), px(16.));
    }
}
