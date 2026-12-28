use super::super::*;
use super::{open_panel, visible_prompt};
use gpui::{AppContext as _, TestAppContext, px, size};

fn seed_router_and_worker(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-ui0c",
            "sessions": [
                {
                    "id": "r-ui0c",
                    "title": "主对话 A",
                    "titled": true,
                    "updated_at": 600,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "推进主对话 A 任务"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "a-1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已拆分后台工单。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-ui0c-1",
                    "title": "核对工单",
                    "titled": true,
                    "updated_at": 610,
                    "role": "worker",
                    "root_session_id": "r-ui0c",
                    "access_mode": "read_only",
                    "status": {"kind": "running"},
                    "messages": [
                        {
                            "id": "w-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "核对数据"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[gpui::test]
fn ui0c_repeat_new_task_preserves_unsent_home_draft_and_failed_submit_creates_no_empty_session(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0c-home-draft");
    let workspace_dir = root.join("ws-draft");
    std::fs::create_dir_all(&workspace_dir).expect("create workspace dir");
    seed_router_and_worker(&root);

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.run_until_parked();

    // 1. Open Session A, type a session draft, then click New Draft.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.open_session("r-ui0c", cx);
            panel.fill_prompt("主对话 A 未发草稿", cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.new_task(cx);
        });
    });
    cx.run_until_parked();

    // Session A's draft must be stashed (not lost), and Home starts fresh.
    cx.update(|cx| {
        let p = panel.read(cx);
        assert_eq!(p.surface, StudioSurface::Home);
        assert_eq!(p.agent.active_session_id(), None);
        assert_eq!(
            p.drafts.get("r-ui0c").map(String::as_str),
            Some("主对话 A 未发草稿"),
            "leaving Session A for a new draft must stash Session A's unsent draft"
        );
    });

    // 2. Type an unsent Home draft and bind a draft workspace, then invoke
    //    `new_task` and `show_new_home` repeatedly: unsent Home draft MUST survive!
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.fill_prompt("新草稿：第四季度合规核对清单", cx);
            let _ = panel.bind_draft_workspace(&workspace_dir, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.new_task(cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let p = panel.read(cx);
        assert_eq!(p.surface, StudioSurface::Home);
        assert_eq!(
            visible_prompt(p, cx),
            "新草稿：第四季度合规核对清单",
            "clicking New Draft while already on Home must preserve unsent Home draft"
        );
        assert!(
            p.draft_workspace.is_none(),
            "clicking New Draft must not silently inherit a prior draft workspace binding"
        );
    });

    // Repeat new_task a third time: unsent draft must still survive cleanly.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.new_task(cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let p = panel.read(cx);
        assert_eq!(
            visible_prompt(p, cx),
            "新草稿：第四季度合规核对清单",
            "repeated new_task while already on Home must preserve unsent Home draft"
        );
    });

    // 3. Genuine failed Home submit (bound workspace removed before send) must NOT
    //    materialize an empty session and must preserve the Home draft.
    let session_count_before =
        cx.update(|cx| panel.read(cx).agent.list_sessions().len());
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            let _ = panel.bind_draft_workspace(&workspace_dir, cx);
        });
    });
    let _ = std::fs::remove_dir_all(&workspace_dir);
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.refresh_board_snapshot(cx);
            panel.send_prompt(cx);
        });
    });
    cx.run_until_parked();

    cx.update(|cx| {
        let p = panel.read(cx);
        assert_eq!(
            p.notice,
            Some("project.folder_unavailable"),
            "failed Home submit must report workspace failure honestly"
        );
        assert_eq!(
            p.agent.list_sessions().len(),
            session_count_before,
            "failed Home submit must not materialize an empty session"
        );
        assert_eq!(p.surface, StudioSurface::Home);
        assert_eq!(p.agent.active_session_id(), None);
        assert_eq!(
            visible_prompt(p, cx),
            "新草稿：第四季度合规核对清单",
            "Home draft must remain intact after failed submit attempt"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0c_ab_integration_plain_send_retry_revision_isolation_and_zero_memory_leak(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0c-ab-boundary");
    seed_router_and_worker(&root);

    let (panel, mut vcx) = {
        let mut slot = None;
        let handle = cx.update(|cx| {
            cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(
                        gpui::Bounds::centered(
                            None,
                            size(px(1280.), px(820.)),
                            cx,
                        ),
                    )),
                    ..gpui::WindowOptions::default()
                },
                |window, cx| {
                    let ui = UiContext::new(
                        flowy_ui::ThemeOptions::default(),
                        false,
                        cx,
                    );
                    let built = cx.new(|cx| {
                        StudioPanel::new(
                            crate::test_support::test_studio_config(
                                root.clone(),
                            ),
                            ui,
                            window,
                            cx,
                        )
                    });
                    slot = Some(built.clone());
                    built
                },
            )
            .expect("open window")
        });
        (
            slot.expect("panel"),
            gpui::VisualTestContext::from_window(handle.into(), cx),
        )
    };
    vcx.run_until_parked();

    // Register a knowledge entry simulating A's memory/knowledge catalog; plain
    // send must NOT leak memory IDs or bodies into PromptSubmission, and
    // removing/pausing it must immediately invalidate catalog lookup.
    panel.update(&mut vcx, |panel, cx| {
        let entries =
            std::sync::Arc::from([crate::composer::KnowledgeMentionSeed {
                entry_id: "mem-secret-32w".to_owned(),
                source_kind: "memory".to_owned(),
                name: "事项A-32万试算".to_owned(),
                usage: Some("仅事项A参考".to_owned()),
                excerpt: "32万试算正文".to_owned(),
            }]);
        let mut bodies = std::collections::HashMap::new();
        bodies.insert(
            "mem-secret-32w".to_owned(),
            "敏感记忆正文：32万试算不可泄露至普通消息".to_owned(),
        );
        panel.set_knowledge_catalog(entries, std::sync::Arc::new(bodies), cx);
        panel.open_session("r-ui0c", cx);
        panel.fill_prompt("普通消息：请汇总本周进度", cx);
    });
    vcx.run_until_parked();

    // Compile plain PromptSubmission and assert zero memory IDs or bodies leak.
    let submission = panel.read_with(&vcx, |panel, cx| {
        panel.composer.read(cx).compile_submission(
            panel.pending_prompt_content().as_ref(),
            panel.active_quote.as_ref(),
            cx,
        )
    });
    assert_eq!(submission.text, "普通消息：请汇总本周进度");
    assert!(
        submission.references.is_empty(),
        "plain send must not inject memory references"
    );
    assert!(
        !submission.text.contains("mem-secret-32w")
            && !submission.text.contains("32万试算"),
        "plain send must not leak memory IDs or body text"
    );

    // Pause / forget knowledge entry -> catalog lookup must immediately lose it.
    panel.update(&mut vcx, |panel, cx| {
        panel.set_knowledge_catalog(
            std::sync::Arc::from([]),
            std::sync::Arc::new(std::collections::HashMap::new()),
            cx,
        );
    });
    vcx.run_until_parked();
    panel.read_with(&vcx, |panel, _| {
        assert!(
            panel.knowledge_catalog.is_empty(),
            "paused/forgotten memory entry must disappear from preview catalog"
        );
    });

    // Work revision draft on w-ui0c-1 and Router draft on r-ui0c must never cross-clear.
    panel.update(&mut vcx, |panel, cx| {
        panel.agent.bind_opus_for_test("r-ui0c").unwrap();
        panel.fill_prompt("总管待发草稿", cx);
        assert!(panel.open_work_in_main_stage(
            "r-ui0c",
            "w-ui0c-1",
            "核对工单".to_owned(),
            cx,
        ));
        panel.begin_work_revision(
            "r-ui0c",
            "w-ui0c-1",
            "核对工单".to_owned(),
            cx,
        );
        panel.fill_prompt("工单修订补充说明", cx);
    });
    vcx.run_until_parked();

    // Returning to Router must restore the Router draft without wiping revision ledger.
    panel.update(&mut vcx, |panel, cx| {
        panel.return_to_router_stage(cx);
    });
    vcx.run_until_parked();
    panel.read_with(&vcx, |panel, cx| {
        assert_eq!(
            visible_prompt(panel, cx),
            "总管待发草稿",
            "returning from Work revision must restore Router's own draft"
        );
        assert!(
            panel.revision_target.is_none(),
            "returning to Router must clear stale Work revision_target"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn seed_r2_multi_root_works(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-1",
            "sessions": [
                {
                    "id": "r-1",
                    "title": "主对话 R1",
                    "titled": true,
                    "updated_at": 700,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "card-r1",
                            "created_at_ms": 700,
                            "prompt": "确认 R1 口径",
                            "impact_boundary": "仅 R1",
                            "options": [
                                {
                                    "object_id": "opt-1",
                                    "label": "口径 A",
                                    "kind": "record",
                                    "extension": "md",
                                    "anchor_summary": "A"
                                }
                            ],
                            "allow_multi": false
                        }
                    ],
                    "messages": [
                        {
                            "id": "r1-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "启动 R1"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-1",
                    "title": "工单 W1",
                    "titled": true,
                    "updated_at": 710,
                    "role": "worker",
                    "root_session_id": "r-1",
                    "access_mode": "read_only",
                    "status": {"kind": "running"},
                    "messages": [
                        {
                            "id": "w1-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "执行 W1"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-2",
                    "title": "工单 W2",
                    "titled": true,
                    "updated_at": 720,
                    "role": "worker",
                    "root_session_id": "r-1",
                    "access_mode": "read_only",
                    "status": {"kind": "running"},
                    "messages": [
                        {
                            "id": "w2-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "执行 W2"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "r-2",
                    "title": "主对话 R2",
                    "titled": true,
                    "updated_at": 650,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "r2-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "启动 R2"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

fn open_visual_panel(
    cx: &TestAppContext,
    store_root: std::path::PathBuf,
) -> (gpui::Entity<StudioPanel>, gpui::VisualTestContext) {
    let mut slot = None;
    let handle = cx.update(|cx| {
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(
                    gpui::Bounds::centered(None, size(px(1280.), px(820.)), cx),
                )),
                ..gpui::WindowOptions::default()
            },
            |window, cx| {
                let ui = UiContext::new(
                    flowy_ui::ThemeOptions::default(),
                    false,
                    cx,
                );
                let built = cx.new(|cx| {
                    StudioPanel::new(
                        crate::test_support::test_studio_config(store_root),
                        ui,
                        window,
                        cx,
                    )
                });
                slot = Some(built.clone());
                built
            },
        )
        .expect("open window")
    });
    let mut vcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    let panel = slot.expect("panel");
    panel.update(&mut vcx, |p, _| {
        if p.agent.is_opus_session("r-1") {
            p.agent.set_creation_enabled(true);
        } else {
            p.agent.bind_opus_for_test("r-1").unwrap();
        }
    });
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
    (panel, vcx)
}

fn r2_draw(vcx: &mut gpui::VisualTestContext) {
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
}

fn r2_type(
    panel: &gpui::Entity<StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
    text: &str,
) {
    let text = text.to_owned();
    vcx.update(|window, cx| {
        let prompt = panel.update(cx, |panel, _| {
            panel.prompt_pending = None;
            panel.prompt_pending_content = None;
            panel.prompt.clone()
        });
        // Update outside `panel.update` so `ComposerView` receives live
        // `InputEvent::Change` and runs `record_draft_edit` on the active key.
        prompt.update(cx, |ed, cx| ed.set_value(text, window, cx));
    });
    r2_draw(vcx);
}

#[gpui::test]
fn r2_bypass_return_from_work_or_receipt_preserves_router_draft_and_persists(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r2-bypass-return");
    seed_r2_multi_root_works(&root);
    let attach_path = root.join("spec.txt");
    std::fs::write(&attach_path, "attachment body").expect("write attachment");

    let (panel, mut vcx) = open_visual_panel(cx, root.clone());
    vcx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.open_session("r-1", cx);
            let meta = crate::composer::ComposerTokenMetadata {
                kind: flowy_composer::context_chips::ContextChipKind::WorkspaceFile,
                display_label: "main.rs".into(),
                canonical_text: "@main.rs".into(),
                skill: None,
                reference: Some(flowy_agent::ContextReference::WorkspaceFile {
                    path: std::path::PathBuf::from("src/main.rs"),
                    display_label: Some("main.rs".into()),
                    is_dir: false,
                }),
                attachment: None,
            };
            let token =
                crate::composer::ComposerTokenCatalog::build_inline_token(
                    "tok-r1-main",
                    &meta,
                );
            panel.composer.update(cx, |composer, cx| {
                composer
                    .host_mut()
                    .token_catalog_mut()
                    .register("tok-r1-main", meta);
                composer.insert_staged_attachment(
                    flowy_agent::AttachmentReference {
                        path: attach_path.clone(),
                        display_name: "spec.txt".into(),
                        mime: "text/plain".into(),
                        byte_len: 15,
                        staged: false,
                    },
                    window,
                    cx,
                );
            });
            let rich = flowy_ui::InputContent::new("主对话核对 @main.rs")
                .with_token(16..24, token)
                .expect("token span");
            panel.set_prompt_content(rich, cx);
            panel.set_active_quote(
                crate::quote::QuoteRole::User,
                "主对话重要引用",
                cx,
            );
        });
    });
    r2_draw(&mut vcx);

    let assert_r1_intact = |panel: &gpui::Entity<StudioPanel>,
                            vcx: &mut gpui::VisualTestContext,
                            label: &str| {
        panel.read_with(vcx, |panel, cx| {
            assert_eq!(
                panel.agent.active_session_id().as_deref(),
                Some("r-1"),
                "{label}: active session must be r-1"
            );
            assert!(
                panel.work_stage.active_view.is_router(),
                "{label}: must be on Router view"
            );
            assert!(
                panel.revision_target.is_none(),
                "{label}: revision_target must be None on Router"
            );
            assert_eq!(
                visible_prompt(panel, cx),
                "主对话核对 @main.rs",
                "{label}: Router rich text lost or overwritten"
            );
            assert_eq!(
                panel.prompt.read(cx).tokens().len(),
                1,
                "{label}: Router inline token lost"
            );
            assert_eq!(
                panel
                    .composer
                    .read(cx)
                    .host()
                    .attachment_tray()
                    .items()
                    .len(),
                1,
                "{label}: Router attachment lost"
            );
            assert_eq!(
                panel.composer.read(cx).host().attachment_tray().items()[0]
                    .attachment
                    .display_name,
                "spec.txt"
            );
            assert_eq!(
                panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
                Some("主对话重要引用"),
                "{label}: Router quote lost"
            );
        });
    };

    // 1. R1 -> W1 (ensure R1 tray/quote don't leak into W1, type W1 draft) -> R2 -> R1.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
        // L2 #1: Pump/refresh_chat inside WorkSession must NOT pop Router's quote back into active_quote.
        panel.refresh_chat(cx);
        panel.sync_quote_session();
    });
    r2_draw(&mut vcx);
    panel.read_with(&vcx, |panel, cx| {
        assert!(
            panel.composer.read(cx).host().attachment_tray().is_empty(),
            "Router attachment must not leak into Work tray"
        );
        assert!(
            panel.active_quote.is_none(),
            "refresh_chat/sync_quote_session must not leak Router quote into WorkSession"
        );
        assert!(
            panel.draft_quotes.contains_key("r-1"),
            "Router quote must stay stashed in draft_quotes while inside WorkSession"
        );
        // L2 #8: Queued Router follow-up pull-back must be disabled inside WorkSession.
        assert!(
            !panel.can_accept_followup_pull_back(cx),
            "Router queued follow-up pull-back must be blocked inside WorkSession"
        );
    });
    r2_type(&panel, &mut vcx, "W1 未发送修订");
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-2", cx));
    r2_draw(&mut vcx);
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx);
    assert_r1_intact(&panel, &mut vcx, "after R1->W1->R2->R1");

    // 2. R1 -> W1 (W1 draft survived!) -> new_task -> R1.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    assert_eq!(
        panel.read_with(&vcx, visible_prompt),
        "W1 未发送修订",
        "W1 unsent draft must survive cross-root detour"
    );
    panel.update(&mut vcx, StudioPanel::new_task);
    r2_draw(&mut vcx);
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx);
    assert_r1_intact(&panel, &mut vcx, "after R1->W1->NewTask->R1");

    // 3. R1 -> ReadOnlyReceipt (empty editor) -> new_task -> R1.
    panel.update(&mut vcx, |panel, cx| {
        let receipt: flowy_agent::AcceptedMessage =
            serde_json::from_value(serde_json::json!({
                "id": "rcpt-ro-r2",
                "text": "回执",
                "created_at_ms": 1,
                "session_hint": "r-1"
            }))
            .expect("receipt");
        panel.open_receipt_in_main_stage(receipt, cx);
    });
    r2_draw(&mut vcx);
    panel.update(&mut vcx, StudioPanel::new_task);
    r2_draw(&mut vcx);
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx);
    assert_r1_intact(
        &panel,
        &mut vcx,
        "after R1->ReadOnlyReceipt->NewTask->R1",
    );

    // 4. Failed navigation while inside W1 must keep W1 live editor/view untouched;
    //    then rebuild StudioPanel and verify R1 & W1 persisted drafts separately.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    r2_type(&panel, &mut vcx, "W1 重启前编辑");
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session("r-missing-999", cx);
        assert!(!panel.open_work_in_main_stage(
            "r-2",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    panel.read_with(&vcx, |panel, cx| {
        assert_eq!(panel.work_stage.active_view.work_id(), Some("w-1"));
        assert_eq!(visible_prompt(panel, cx), "W1 重启前编辑");
    });
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-2", cx));
    r2_draw(&mut vcx);
    drop(panel);
    drop(vcx);
    super::close_test_windows(cx);

    let (rebuilt, mut vcx2) = open_visual_panel(cx, root.clone());
    rebuilt.update(&mut vcx2, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx2);
    assert_r1_intact(&rebuilt, &mut vcx2, "after full StudioPanel rebuild");
    // Verify compiled submission & send target on rebuilt R1 stays on Router r-1 (never W1).
    let rev_dispatches =
        std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rev_ref = rev_dispatches.clone();
    rebuilt.update(&mut vcx2, |panel, _| {
        panel.revision_dispatch_observer =
            Some(std::sync::Arc::new(move |_, _, _, _| {
                rev_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                gpui::Task::ready(Err("unexpected revise_work"))
            }));
    });
    let compiled = rebuilt.read_with(&vcx2, |panel, cx| {
        panel.composer.read(cx).compile_submission(
            panel.pending_prompt_content().as_ref(),
            panel.active_quote.as_ref(),
            cx,
        )
    });
    assert_eq!(compiled.references.len(), 1);
    assert_eq!(compiled.attachments.len(), 1);
    assert_eq!(
        compiled.quote.as_ref().map(|q| q.excerpt.as_str()),
        Some("主对话重要引用")
    );
    rebuilt.update(&mut vcx2, |panel, cx| {
        panel.cloud_ready = true;
        panel.send_prompt(cx);
    });
    r2_draw(&mut vcx2);
    assert_eq!(
        rev_dispatches.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "sending restored R1 draft must target Router r-1, never W1 revise_work"
    );

    rebuilt.update(&mut vcx2, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx2);
    assert_eq!(
        rebuilt.read_with(&vcx2, visible_prompt),
        "W1 重启前编辑",
        "W1 draft must persist under its own view-scoped key"
    );

    drop(rebuilt);
    drop(vcx2);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r2_work_member_switch_and_same_root_attention_preserve_separate_drafts(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r2-member-switch");
    seed_r2_multi_root_works(&root);
    let (panel, mut vcx) = open_visual_panel(cx, root.clone());

    panel.update(&mut vcx, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx);
    r2_type(&panel, &mut vcx, "R1 主草稿");

    // R1 -> W1 -> W2 -> W1 -> W2.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    r2_type(&panel, &mut vcx, "W1 草稿");

    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-2",
            "工单 W2".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    assert_eq!(panel.read_with(&vcx, visible_prompt), "");
    r2_type(&panel, &mut vcx, "W2 草稿");

    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    assert_eq!(panel.read_with(&vcx, visible_prompt), "W1 草稿");

    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-2",
            "工单 W2".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    assert_eq!(panel.read_with(&vcx, visible_prompt), "W2 草稿");

    // Same-root attention jump from W2 must restore R1 draft and preserve W2 draft.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_attention_target(
            crate::AttentionNavTarget {
                root_session_id: "r-1".into(),
                owner_session_id: Some("r-1".into()),
                card_id: Some("card-r1".into()),
                receipt_id: None,
                event_key: None,
                fallback_title: None,
            },
            cx,
        );
    });
    r2_draw(&mut vcx);
    panel.read_with(&vcx, |panel, cx| {
        assert!(panel.work_stage.active_view.is_router());
        assert_eq!(visible_prompt(panel, cx), "R1 主草稿");
    });

    // Re-enter W2 -> W2 draft preserved; same-root open_session("r-1") returns to R1.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-2",
            "工单 W2".into(),
            cx
        ));
    });
    r2_draw(&mut vcx);
    assert_eq!(panel.read_with(&vcx, visible_prompt), "W2 草稿");
    panel.update(&mut vcx, |panel, cx| panel.open_session("r-1", cx));
    r2_draw(&mut vcx);
    panel.read_with(&vcx, |panel, cx| {
        assert!(panel.work_stage.active_view.is_router());
        assert_eq!(visible_prompt(panel, cx), "R1 主草稿");
    });

    // L2 #2: refresh_sessions_after_delete with cleared active session while in WorkSession
    // must reset work_stage & revision_target so Home is never wedged.
    panel.update(&mut vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-1",
            "w-1",
            "工单 W1".into(),
            cx
        ));
        let _ = panel.agent.clear_active();
        panel.refresh_sessions_after_delete(cx);
    });
    r2_draw(&mut vcx);
    panel.read_with(&vcx, |panel, cx| {
        assert_eq!(panel.surface, StudioSurface::Home);
        assert!(!panel.work_stage.is_active());
        assert!(panel.revision_target.is_none());
        assert!(panel.work_stage_draft_key().is_none());
        assert_eq!(visible_prompt(panel, cx), "");
    });

    drop(panel);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}
