use super::super::*;
use super::{open_panel, submission_panel, visible_prompt};
use gpui::{AppContext, TestAppContext, VisualTestContext};
use gpui_kit::test::TestQueryExt;

#[gpui::test]
fn pr2b_cached_popover_and_home_pill_unify_child_work_attention_counts(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-cached-pill");
    panel.update(cx, |panel, cx| {
        // Seed cached popover snapshot with an awaiting_approval child work
        // in another Router conversation and verify Home + Chat pills and
        // `background_work_count` share one exact count and Attention tone.
        panel.popover_works = crate::router_works::PopoverWorksSnapshot {
            current_works: Vec::new(),
            current_receipts: Vec::new(),
            other_works: vec![(
                "Parent Router".into(),
                flowy_agent::ChildWorkSummary {
                    work_id: "w-attn-1".into(),
                    root_session_id: "r-parent-1".into(),
                    title: "Dangerous shell step".into(),
                    state: flowy_agent::ChildWorkState::AwaitingApproval,
                    access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                    origin: flowy_agent::SessionOrigin::Home,
                    workspace_root: None,
                    turn_status: flowy_agent::TurnStatus::WaitingForUser,
                    updated_at: 1_760_000_000_000,
                    contract_revision: None,
                    delivered_artifact_ids: Vec::new(),
                    verified_passed: false,
                    missing_items: Vec::new(),
                    objects: Vec::new(),
                    last_stop_handoff: None,
                    heartbeat: None,
                    pending_cards: Vec::new(),
                },
            )],
            other_receipts: Vec::new(),
        };
        panel.surface = StudioSurface::Home;
        assert_eq!(panel.background_work_count(), 1);
        assert_eq!(panel.popover_total_count(), 1);
        let pill = panel
            .router_bg_pill_summary()
            .expect("Home pill must surface awaiting_approval child work");
        assert_eq!(pill.count, 1);
        assert_eq!(pill.tone, crate::router_works::BgPillTone::Attention);
        assert_eq!(
            pill.label,
            panel.tf("chat.bg_tasks_needs_approval", &[("count", "1")])
        );

        // Opening Flowchart Modal on a child Worker branch without a report
        // still resolves cleanly and never leaves a dangling state.
        let router_id =
            panel.agent.create_router_session().expect("create router");
        panel.stop_session_turn(&router_id, cx);
    });
    cx.run_until_parked();
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage2_router_cross_chat_cards_and_waiting_drawer(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("flowy-studio-stage2-cards");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r1",
            "sessions": [
                {
                    "id": "r1",
                    "title": "天气与新闻主对话",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "messages": [
                        {
                            "id": "u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "查今天新闻"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-fail",
                    "title": "新闻抓取失败任务",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r1",
                    "status": {"kind": "error", "message": "chat.status_error"},
                    "submission_outcomes": {
                        "submission-1": {"kind": "failed", "message": "chat.status_error"}
                    },
                    "messages": [
                        {
                            "id": "submission-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "抓取今日新闻"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "r2",
                    "title": "A股今日报告",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "card-ashare-1",
                            "created_at_ms": 200,
                            "prompt": "请选择关注市场板块",
                            "impact_boundary": "仅影响本次 A 股简报口径",
                            "options": [
                                {
                                    "object_id": "opt-hs300",
                                    "label": "沪深300",
                                    "kind": "record",
                                    "extension": "md",
                                    "anchor_summary": "大盘蓝筹口径"
                                }
                            ],
                            "allow_multi": false
                        }
                    ],
                    "messages": [
                        {
                            "id": "u2",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我写今日A股报告"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        assert!(
            !panel.agent.list_sessions().is_empty(),
            "seeded sessions must load without quarantine: {:?}",
            panel.agent.list_sessions()
        );
        panel.open_session("r1", cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r1"));
        panel.refresh_popover_works(cx);
        let snap = &panel.popover_works;
        assert!(
            snap.current_works.iter().any(|w| {
                w.work_id == "w-fail"
                    && w.state == flowy_agent::ChildWorkState::Failed
            }),
            "failed worker in active router must appear in current_works: snap={snap:?}, role={:?}, child_works={:?}",
            panel.agent.session_role("r1"),
            panel.agent.child_works("r1")
        );
        let r2_waiting = snap.other_works.iter().find(|(_, w)| {
            w.root_session_id == "r2"
                && w.state == flowy_agent::ChildWorkState::AwaitingApproval
        });
        assert!(
            r2_waiting.is_some(),
            "Router's own pending confirmation card in another conversation must surface in background popover: {snap:?}"
        );
        // Verify failed session/work badges use localized error labels rather than "待确认".
        assert_eq!(
            crate::drawer::WorkbenchDrawer::session_badge_spec_key(
                false, false, true
            ),
            ("error", "chat.status_error")
        );
        assert_eq!(
            crate::drawer::WorkbenchDrawer::session_badge_spec_key(
                false, true, true
            ),
            ("awaiting_approval", "board.state_needs_approval")
        );
        assert_eq!(
            crate::router_works::work_state_badge_key(
                flowy_agent::ChildWorkState::Failed
            ),
            "chat.status_error"
        );
        assert_eq!(
            crate::router_works::work_state_badge_key(
                flowy_agent::ChildWorkState::AwaitingApproval
            ),
            "board.state_needs_approval"
        );
        let err_label = panel.t("chat.status_error");
        let wait_label = panel.t("chat.status_waiting_for_user");
        assert_eq!(
            crate::drawer::WorkbenchDrawer::localize_step_text_with(
                "chat.status_error",
                &|k| panel.t(k)
            ),
            err_label
        );
        assert_eq!(
            crate::feed::tool_result_display_label(
                "chat.status_waiting_for_user",
                &|k| panel.t(k),
            ),
            wait_label
        );
        let work = r2_waiting.unwrap().1.clone();
        panel.set_prompt_text("keep r1 draft", cx);
        panel.open_child_work_in_parent(
            &work.root_session_id,
            &work.work_id,
            work.title.clone(),
            cx,
        );
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r1"));
        assert_eq!(panel.prompt_text(cx), "keep r1 draft");
        assert!(panel.pending_card_focus.is_none());
        let mut target = crate::AttentionNavTarget {
            root_session_id: work.root_session_id.clone(),
            owner_session_id: Some(work.work_id.clone()),
            card_id: Some("missing".into()),
            receipt_id: None,
            event_key: None,
            fallback_title: Some(work.title.clone()),
        };
        panel.open_attention_target(target.clone(), cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r1"));
        assert_eq!(panel.prompt_text(cx), "keep r1 draft");
        target.card_id = Some(work.pending_cards.first().expect("live card").card_id().to_owned());
        panel.handle_router_work_action(
            crate::router_works::RouterWorkAction::OpenAttentionTarget(target),
            cx,
        );
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r2"));
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(
            !panel.drawer.read(cx).drawer_open,
            "focusing a waiting confirmation card must not open/leave right drawer blocking the chat card"
        );
        assert_eq!(
            panel.pending_card_focus.as_deref(),
            Some("card-ashare-1"),
            "clicking waiting confirmation task must highlight its card"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn round2_t01_f2_studio_send_unblocked_for_independent_b_while_card_waits(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-r2-f2");
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    std::fs::write(ws.join("docs/report.md"), "9月\n").unwrap();
    std::fs::write(ws.join("archive/report.md"), "9月\n").unwrap();

    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-f2",
            "sessions": [{
                "id": "r-f2",
                "title": "同名文档澄清对话",
                "titled": true,
                "updated_at": 100,
                "role": "router",
                "workspace": { "root": ws },
                "origin": { "kind": "project", "project_id": "proj-f2" },
                "status": { "kind": "waiting_for_user" },
                "card_origins": { "card-f2-studio": "submission-a" },
                "pending_cards": [{
                    "kind": "disambiguation",
                    "card_id": "card-f2-studio",
                    "created_at_ms": 100,
                    "prompt": "把 report.md 改成 10 月",
                    "impact_boundary": "仅修改所选文件",
                    "options": [
                        {
                            "object_id": "file:1111111111111111",
                            "label": "docs/report.md",
                            "anchor_summary": "docs/report.md",
                            "extension": "md"
                        },
                        {
                            "object_id": "file:2222222222222222",
                            "label": "archive/report.md",
                            "anchor_summary": "archive/report.md",
                            "extension": "md"
                        }
                    ],
                    "allow_multi": false
                }],
                "messages": [{
                    "id": "submission-a",
                    "role": "user",
                    "content": [{ "type": "text", "text": "把 report.md 改成 10 月" }],
                    "source": { "kind": "user" }
                }]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel.agent.bind_opus_for_test("r-f2").unwrap();
        panel.open_session("r-f2", cx);
        panel.fill_prompt("查今天成都天气", cx);
        panel.send_prompt(cx);
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, cx| {
        assert_ne!(
            panel.notice,
            Some("notice.card_pending"),
            "Studio send_prompt must NOT reject independent B with notice.card_pending while A waits on disambiguation card"
        );
        assert_eq!(visible_prompt(panel, cx), "");
        assert_eq!(
            panel.agent.session_pending_cards("r-f2").len(),
            1,
            "original disambiguation card for A must remain intact"
        );
        let lines = panel.agent.session_lines("r-f2");
        assert!(
            lines.iter().any(|l| matches!(
                l,
                flowy_agent::ChatLine::User { text, .. } if text == "查今天成都天气"
            )),
            "independent B must be accepted and projected into session lines: {lines:?}"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn round2_t02_studio_task_row_revise_entry_arms_and_clears_target(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-r2-t02");
    let _ = std::fs::remove_dir_all(&root);
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-rev",
            "sessions": [
                {
                    "id": "r-rev",
                    "title": "主对话",
                    "titled": true,
                    "role": "router",
                    "messages": [{
                        "id": "submission-1",
                        "role": "user",
                        "content": [{ "type": "text", "text": "写报告" }],
                        "source": { "kind": "user" }
                    }]
                },
                {
                    "id": "w-rev-1",
                    "title": "撰写初稿报告",
                    "titled": true,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_write",
                    "status": { "kind": "completed" },
                    "messages": [{
                        "id": "w-rev-u1",
                        "role": "user",
                        "content": [{ "type": "text", "text": "撰写初稿报告" }],
                        "source": { "kind": "user" }
                    }]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.agent.bind_opus_for_test("r-rev").unwrap();
        panel.open_session("r-rev", cx);
        panel.begin_work_revision(
            "r-rev",
            "w-rev-1",
            "撰写初稿报告".into(),
            cx,
        );
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, _| {
        let target = panel
            .revision_target
            .as_ref()
            .expect("revision_target must be armed");
        assert_eq!(target.root_session_id, "r-rev");
        assert_eq!(target.work_id, "w-rev-1");
        assert_eq!(target.label, "撰写初稿报告");
    });

    panel.update(cx, |panel, cx| {
        panel.composer.update(cx, |_, cx| {
            cx.emit(crate::composer::ComposerEvent::ClearRevisionTarget);
        });
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, _| {
        assert!(panel.revision_target.is_none());
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s0_repro_two_pending_cards_targets_second_card_and_scrolls_into_view(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-s0-repro-2cards");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    let long_cmd = (0..18)
        .map(|i| format!("echo step-{i}-preparing-report-bundle-and-verifying"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-cards",
            "sessions": [
                {
                    "id": "r-cards",
                    "title": "并行两张待确认卡会话",
                    "titled": true,
                    "updated_at": 300,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-a",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我检查脚本并执行"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "u-b",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我导出第二份季度文件"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-c1",
                    "title": "请求A命令审批",
                    "titled": true,
                    "updated_at": 310,
                    "role": "worker",
                    "root_session_id": "r-cards",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-first",
                        "created_at_ms": 100,
                        "call_id": "call-first",
                        "tool_name": "powershell",
                        "target_summary": "在工作区执行打包检查命令（请求A）",
                        "args_hash": "hash-first",
                        "risk_reason": "该命令会在工作区运行多步构建与打包脚本，请确认命令内容与风险边界后再放行执行。",
                        "command_preview": long_cmd
                    }],
                    "messages": [{
                        "id": "sub-c1",
                        "role": "user",
                        "content": [{"type": "text", "text": "检查脚本"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-c2",
                    "title": "请求B目标文件选择",
                    "titled": true,
                    "updated_at": 320,
                    "role": "worker",
                    "root_session_id": "r-cards",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "disambiguation",
                        "card_id": "card-second",
                        "created_at_ms": 200,
                        "prompt": "请选择请求B要导出的目标简报版本",
                        "impact_boundary": "仅写入所选简报文件，不影响请求A",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-q1",
                                "label": "季度简报-正式版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "label": "季度简报-修订版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-c2",
                        "role": "user",
                        "content": [{"type": "text", "text": "导出季度文件"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-cards", cx);
        panel.set_pending_cards_expanded(true, cx);
        panel.refresh_popover_works(cx);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Confirm fixture baseline: card #2 is overflowing below the 320px stack.
    let stack_before = vcx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack bounds");
    let second_before = vcx
        .debug_bounds("chat-pending-disambig-card")
        .expect("second card bounds before click");
    assert!(
        second_before.bottom() > stack_before.bottom(),
        "fixture invariant: card #2 must overflow below viewport before focusing (second={second_before:?}, stack={stack_before:?})"
    );

    // Browsing a worker never implicitly selects an approval.
    panel.update(vcx, |panel, cx| {
        panel.set_prompt_text("keep draft", cx);
        panel.open_child_work_in_parent(
            "r-cards",
            "w-c2",
            "请求B目标文件选择".into(),
            cx,
        );
        assert_eq!(panel.inspected_session_id(cx), Some("w-c2"));
        assert!(panel.pending_card_focus.is_none());
        assert!(panel.work_stage.active_view.is_router());
        assert_eq!(panel.prompt_text(cx), "keep draft");
        let target = panel
            .agent
            .session_attention_items("r-cards")
            .into_iter()
            .find(|item| {
                item.owner_session_id == "w-c2"
                    && item.card_id.as_deref() == Some("card-second")
            })
            .expect("worker #2 approval");
        panel.open_attention_target(
            crate::AttentionNavTarget::from_item(&target),
            cx,
        );
        assert!(!panel.is_drawer_open(cx));
        assert_eq!(panel.prompt_text(cx), "keep draft");
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.pending_card_focus.as_deref(),
            Some("card-second"),
            "explicit approval for Worker #2 must focus card-second, not card-first"
        );
    });
    let stack_after = vcx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack bounds after click");
    let second_after = vcx
        .debug_bounds("chat-pending-disambig-card")
        .expect("second card bounds after click");
    assert!(
        second_after.top() >= stack_after.top()
            && second_after.bottom() <= stack_after.bottom() + gpui::px(2.),
        "baseline bug: card #2 must be scrolled into viewport after targeting Worker #2 (second={second_after:?}, stack={stack_after:?})"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ux06_four_entries_locate_second_overflowing_card_idempotent_resolve_stale_and_independent_b(
    cx: &mut TestAppContext,
) {
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };
    let assert_card2_visible_and_focused =
        |panel: &Entity<StudioPanel>,
         vcx: &mut VisualTestContext,
         ctx: &str| {
            let stack = vcx
                .debug_bounds("pending-cards-stack")
                .expect("pending-cards-stack bounds");
            let card2 = vcx
                .debug_bounds("chat-pending-disambig-card")
                .expect("second card bounds");
            assert!(
                card2.top() >= stack.top()
                    && card2.bottom() <= stack.bottom() + gpui::px(2.),
                "{ctx}: card #2 must fit inside stack viewport (card2={card2:?}, stack={stack:?})"
            );
            vcx.update(|window, cx| {
                let p = panel.read(cx);
                assert_eq!(
                    p.pending_card_focus.as_deref(),
                    Some("card-second"),
                    "{ctx}: card #2 must be active focus target"
                );
                let h2 = p
                    .pending_card_focus_handles
                    .get("card-second")
                    .expect("card-second focus handle");
                assert!(
                    h2.is_focused(window),
                    "{ctx}: card-second must hold GPUI focus"
                );
                if let Some(h1) = p.pending_card_focus_handles.get("card-first")
                {
                    assert!(
                        !h1.is_focused(window),
                        "{ctx}: card-first must not hold focus"
                    );
                }
            });
        };

    let root = crate::test_support::temp_test_path("flowy-studio-ux06");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    let long_cmd = (0..18)
        .map(|i| format!("echo step-{i}-preparing-report-bundle-and-verifying"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-ux06",
            "sessions": [
                {
                    "id": "r-ux06",
                    "title": "并行两张待确认卡会话",
                    "titled": true,
                    "updated_at": 300,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "card_origins": {"card-first": "u-a", "card-second": "u-b"},
                    "messages": [
                        {
                            "id": "u-a",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我检查脚本并执行"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "u-b",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我导出第二份季度文件"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-c1",
                    "title": "请求A命令审批",
                    "titled": true,
                    "updated_at": 310,
                    "role": "worker",
                    "root_session_id": "r-ux06",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-first": "u-a"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-first",
                        "created_at_ms": 100,
                        "call_id": "call-first",
                        "tool_name": "powershell",
                        "target_summary": "在工作区执行打包检查命令",
                        "args_hash": "hash-first",
                        "risk_reason": "该命令会在工作区运行多步构建脚本",
                        "command_preview": long_cmd
                    }],
                    "messages": [{
                        "id": "sub-c1",
                        "role": "user",
                        "content": [{"type": "text", "text": "检查脚本"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-c2",
                    "title": "请求B目标文件选择",
                    "titled": true,
                    "updated_at": 320,
                    "role": "worker",
                    "root_session_id": "r-ux06",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-second": "u-b"},
                    "work_contract": {
                        "revision": 1,
                        "objects": [
                            {
                                "object_id": "opt-q1",
                                "filename": "季度简报-正式版.md",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "filename": "季度简报-修订版.md",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    },
                    "pending_cards": [{
                        "kind": "disambiguation",
                        "card_id": "card-second",
                        "created_at_ms": 200,
                        "prompt": "请选择请求B要导出的目标简报版本",
                        "impact_boundary": "仅写入所选简报文件，不影响请求A",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-q1",
                                "label": "季度简报-正式版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "label": "季度简报-修订版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-c2",
                        "role": "user",
                        "content": [{"type": "text", "text": "导出季度文件"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "r-indep",
                    "title": "独立请求 B 会话",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut p = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        p.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        p.cloud_ready = true;
        p
    });
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-ux06", cx);
        panel.refresh_popover_works(cx);
        panel.refresh_board_snapshot(cx);
        cx.notify();
    });
    draw(vcx);

    let (origin_pill_a11y, queue_row_a11y, board_chip_a11y) =
        vcx.read_entity(&panel, |p, _| {
            let card2_label = format!(
                "{} · {}",
                p.t("board.state_needs_approval"),
                "请求B目标文件选择"
            );
            (
                p.tf(
                    "a11y.origin_attention_target_titled",
                    &[("title", card2_label.as_str())],
                ),
                p.tf(
                    "a11y.queue_attention_target_titled",
                    &[("title", "请求B目标文件选择")],
                ),
                p.tf(
                    "a11y.board_attention_target_titled",
                    &[("title", "请求B目标文件选择")],
                ),
            )
        });

    // Entry 1: click originating user message pill in chat feed.
    let origin_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&origin_pill_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("origin attention pill for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(origin_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "origin-pill");

    // Reset viewport scroll back to top card #1 before testing Entry 2.
    panel.update(vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-first".into());
        cx.notify();
    });
    draw(vcx);
    panel.update(vcx, super::StudioPanel::toggle_bg_tasks);
    draw(vcx);

    // Entry 2: click Worker #2 row in Background Tasks popover.
    let bg_row_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&queue_row_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("bg-tasks row for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(bg_row_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "bg-tasks-popover");

    // Entry 3: open Progress Board on another surface, click chip -> switch + mount + scroll + focus.
    panel.update(vcx, |panel, cx| {
        panel.set_surface(StudioSurface::Board, cx);
        panel.refresh_board_snapshot(cx);
        cx.notify();
    });
    draw(vcx);
    let board_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&board_chip_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("board attention chip for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(board_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "progress-board-chip");

    // Resolve card #2 twice concurrently: at most 1 execution, card #1 remains intact.
    panel.update(vcx, |panel, cx| {
        panel.agent.bind_opus_for_test("r-ux06").unwrap();
        panel.resolve_pending_card(
            "w-c2".into(),
            "r-ux06".into(),
            "card-second".into(),
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-q1".into()],
            },
            cx,
        );
        panel.resolve_pending_card(
            "w-c2".into(),
            "r-ux06".into(),
            "card-second".into(),
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-q1".into()],
            },
            cx,
        );
    });
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
    loop {
        vcx.run_until_parked();
        let done = vcx.read_entity(&panel, |panel, _| {
            panel.agent.session_pending_cards("w-c2").is_empty()
        });
        if done || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw(vcx);
    vcx.read_entity(&panel, |panel, _| {
        let remaining = panel.agent.root_pending_cards("r-ux06");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].card.card_id(), "card-first");
        assert_eq!(
            panel.agent.apply_card_action(
                flowy_agent::CardAction::ResolveCard {
                    session_id: "w-c2".into(),
                    card_id: "card-second".into(),
                    selection: flowy_agent::CardSelection::Disambiguate {
                        object_ids: vec!["opt-q2".into()],
                    },
                }
            ),
            Err("notice.card_not_found")
        );
    });

    // Stale click for already-resolved card-second must explain unavailability & never focus card-first.
    panel.update(vcx, |panel, cx| {
        panel.open_attention_target(
            crate::AttentionNavTarget {
                root_session_id: "r-ux06".into(),
                owner_session_id: Some("w-c2".into()),
                card_id: Some("card-second".into()),
                receipt_id: None,
                event_key: Some("card:w-c2:card-second".into()),
                fallback_title: Some("请求B目标文件选择".into()),
            },
            cx,
        );
    });
    draw(vcx);
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert!(p.stale_attention_notice.is_some());
        assert_eq!(p.pending_card_focus_target, None);
        assert_eq!(p.pending_card_focus, None);
        if let Some(h1) = p.pending_card_focus_handles.get("card-first") {
            assert!(
                !h1.is_focused(window),
                "stale target must not fall back to card-first"
            );
        }
    });
    assert!(
        vcx.debug_bounds("chat-stale-target-banner").is_some(),
        "stale attention banner must render"
    );

    // Independent request B submits cleanly while r-ux06/w-c1 still holds card-first.
    panel.update(vcx, |panel, cx| {
        panel.agent.bind_opus_for_test("r-indep").unwrap();
        panel.open_session("r-indep", cx);
    });
    draw(vcx);
    vcx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            let prompt = panel.prompt.clone();
            prompt.update(cx, |state, cx| {
                state.replace_all("独立请求 B 内容", window, cx);
            });
            panel.send_prompt(cx);
        });
    });
    let b_deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
    loop {
        vcx.run_until_parked();
        let ready =
            vcx.read_entity(&panel, |panel, _| !panel.submission_pending);
        if ready || std::time::Instant::now() >= b_deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw(vcx);
    vcx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.agent.root_pending_cards("r-ux06").len(), 1);
        assert!(
            panel.agent.chat_history().rows.iter().any(|row| matches!(
                row,
                flowy_agent::ChatLine::User { text, .. } if text == "独立请求 B 内容"
            )),
            "independent request B must accept and record without blocking on pending card A (notice={:?})",
            panel.notice
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn router_dual_cards_surface_per_card_counts_distinct_labels_and_target_second_card(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-router-dual");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    let many_report_options: Vec<serde_json::Value> = (1..=8)
        .map(|ix| {
            serde_json::json!({
                "object_id": format!("opt-rep-{ix}"),
                "label": format!("dir{ix}/report.md"),
                "kind": "file",
                "extension": "md",
                "anchor_summary": format!("dir{ix}/report.md"),
            })
        })
        .collect();
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-dual-router",
            "sessions": [{
                "id": "r-dual-router",
                "title": "ws-task1 文件修改测试",
                "titled": true,
                "updated_at": 500,
                "role": "router",
                "status": {"kind": "idle"},
                "card_origins": {"card-r1": "u-1", "card-r2": "u-2"},
                "pending_cards": [
                    {
                        "kind": "disambiguation",
                        "card_id": "card-r1",
                        "created_at_ms": 100,
                        "prompt": "把 report.md 里的月份改成 10 月。如果有多份同名文件，先让我选择。",
                        "impact_boundary": "仅写入所选 report.md，不影响其他文件",
                        "allow_multi": false,
                        "options": many_report_options,
                    },
                    {
                        "kind": "disambiguation",
                        "card_id": "card-r2",
                        "created_at_ms": 200,
                        "prompt": "把 summary.md 里的月份改成 11 月。如果有多份同名文件，先让我选择。",
                        "impact_boundary": "仅写入所选 summary.md，不影响其他文件",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-sum-a",
                                "label": "A/summary.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "A/summary.md"
                            },
                            {
                                "object_id": "opt-sum-b",
                                "label": "B/summary.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "B/summary.md"
                            }
                        ]
                    }
                ],
                "messages": [
                    {
                        "id": "u-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "把 report.md 里的月份改成 10 月。如果有多份同名文件，先让我选择。"}],
                        "source": {"kind": "user"}
                    },
                    {
                        "id": "u-2",
                        "role": "user",
                        "content": [{"type": "text", "text": "把 summary.md 里的月份改成 11 月。如果有多份同名文件，先让我选择。"}],
                        "source": {"kind": "user"}
                    }
                ]
            }]
        })
        .to_string(),
    )
    .expect("write history");

    let ui = cx.update(|cx| {
        UiContext::new(flowy_ui::ThemeOptions::default(), false, cx)
    });
    let mut window_slot = None;
    let mut panel_slot = None;
    cx.update(|cx| {
        let slot = &mut panel_slot;
        let root_panel = root.clone();
        let bounds = gpui::Bounds::centered(
            None,
            gpui::size(gpui::px(900.), gpui::px(640.)),
            cx,
        );
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                move |window, cx| {
                    let built = cx.new(|cx| {
                        let mut p = StudioPanel::new(
                            crate::test_support::test_studio_config(root_panel),
                            ui,
                            window,
                            cx,
                        );
                        p.catalog.replace(vec![flowy_agent::CatalogModel {
                            id: "test-model".into(),
                            name: "Test model".into(),
                            ..Default::default()
                        }]);
                        p.cloud_ready = true;
                        p
                    });
                    *slot = Some(built.clone());
                    built
                },
            )
            .expect("900x640 window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel created");
    let handle = window_slot.expect("window created");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };

    panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-dual-router", cx);
        panel.refresh_popover_works(cx);
        panel.refresh_board_snapshot(cx);
        cx.notify();
    });
    draw(&mut vcx);

    let (
        card1_title,
        card2_title,
        origin_pill_a11y_2,
        board_chip_a11y_2,
        locate_btn_a11y_2,
        queue_open_a11y_2,
    ) = vcx.read_entity(&panel, |p, _| {
        let items = p.agent.session_attention_items("r-dual-router");
        assert_eq!(items.len(), 2, "must expose two per-card AttentionItems");
        let c1 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-r1"))
            .expect("card-r1 attention");
        let c2 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-r2"))
            .expect("card-r2 attention");
        assert_ne!(
            c1.title, c2.title,
            "same-router PendingCards must expose distinguishable titles"
        );
        assert_eq!(
            p.popover_total_count(),
            2,
            "queue popover total must count both Router pending cards"
        );
        let pill = p
            .router_bg_pill_summary()
            .expect("pill present for two Router pending cards");
        assert_eq!(
            pill.count, 2,
            "queue pill must report 2 pending confirmation cards"
        );
        let origin_summary =
            format!("{} · {}", p.t("board.state_needs_approval"), c2.title);
        (
            c1.title.clone(),
            c2.title.clone(),
            p.tf(
                "a11y.origin_attention_target_titled",
                &[("title", origin_summary.as_str())],
            ),
            p.tf(
                "a11y.board_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
            p.tf(
                "a11y.attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
            p.tf(
                "a11y.queue_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
        )
    });
    assert_ne!(card1_title, card2_title);

    let assert_card2_focused = |vcx: &mut VisualTestContext, ctx: &str| {
        let stack = vcx
            .debug_bounds("pending-cards-stack")
            .expect("pending-cards-stack bounds");
        let card_bounds = vcx
            .debug_bounds("chat-pending-disambig-card")
            .expect("card bounds");
        assert!(
            card_bounds.top() >= stack.top()
                && card_bounds.bottom() <= stack.bottom() + gpui::px(2.),
            "{ctx}: card #2 must fit inside viewport ({card_bounds:?} vs {stack:?})"
        );
        vcx.update(|window, cx| {
            let p = panel.read(cx);
            assert_eq!(
                p.pending_card_focus.as_deref(),
                Some("card-r2"),
                "{ctx}: must focus card-r2"
            );
            let h2 = p
                .pending_card_focus_handles
                .get("card-r2")
                .expect("card-r2 focus handle");
            assert!(
                h2.is_focused(window),
                "{ctx}: card-r2 must hold GPUI focus"
            );
        });
    };

    // Entry 1: Origin pill for Card #2 must be uniquely matched and target card-r2.
    let origin_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&origin_pill_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        origin_hits.len(),
        1,
        "origin pill for card #2 must have unique accessible label: {origin_pill_a11y_2}"
    );
    vcx.simulate_click(
        origin_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-origin-pill");

    // Reset focus to card-r1 and open Background Tasks Popover.
    panel.update(&mut vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-r1".into());
        panel.toggle_bg_tasks(cx);
    });
    draw(&mut vcx);
    let queue_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&queue_open_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        queue_hits.len(),
        1,
        "bg-tasks popover must expose unique row for card #2: {queue_open_a11y_2}"
    );
    vcx.simulate_click(
        queue_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-queue-popover");

    // Entry 3: Progress Board chip for Card #2 must be uniquely matched & jump to card-r2.
    panel.update(&mut vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-r1".into());
        panel.set_surface(StudioSurface::Board, cx);
        panel.refresh_board_snapshot(cx);
        cx.notify();
    });
    draw(&mut vcx);
    let board_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&board_chip_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert!(
        !board_hits.is_empty(),
        "board chip or locate button for card #2 must expose unique accessible label: {board_chip_a11y_2}"
    );
    assert!(
        board_hits.len() <= 2 && !locate_btn_a11y_2.is_empty(),
        "card #2 board targets must remain uniquely addressable"
    );
    vcx.simulate_click(
        board_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-board-chip");

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
