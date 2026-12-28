use super::super::*;
use super::open_panel;
use gpui::{AppContext, Focusable as _, TestAppContext, px, size};
use gpui_kit::test::TestQueryExt;

fn seed_multi_root_same_named_works(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-a",
            "sessions": [
                {
                    "id": "r-a",
                    "title": "项目 A 主对话",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "ra-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "拆分项目 A 核对工单"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "ra-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已安排项目 A 核对工单。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-a-1",
                    "title": "季度报表核对",
                    "titled": true,
                    "updated_at": 210,
                    "role": "worker",
                    "root_session_id": "r-a",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": [
                        {
                            "id": "wa1-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "核对项目 A 报表"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "wa1-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "项目 A 报表核对通过。\n\n| Name | Count |\n| --- | ---: |\n| A | 2 |"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-a-2",
                    "title": "交付提纲整理",
                    "titled": true,
                    "updated_at": 220,
                    "role": "worker",
                    "root_session_id": "r-a",
                    "access_mode": "read_write",
                    "status": {"kind": "running"},
                    "messages": [
                        {
                            "id": "wa2-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "整理交付提纲"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "r-b",
                    "title": "项目 B 主对话",
                    "titled": true,
                    "updated_at": 150,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "rb-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "拆分项目 B 核对工单"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "rb-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已安排项目 B 核对工单。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-b-1",
                    "title": "季度报表核对",
                    "titled": true,
                    "updated_at": 160,
                    "role": "worker",
                    "root_session_id": "r-b",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": [
                        {
                            "id": "wb1-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "核对项目 B 报表"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "wb1-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "项目 B 报表核对通过。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[test]
fn ui0a_drawer_default_width_is_500_logical_px() {
    assert!(
        (crate::drawer::DRAWER_DEFAULT_W - 500.0).abs() < f32::EPSILON,
        "UI-0a requires default workbench drawer width 500 logical px, got {}",
        crate::drawer::DRAWER_DEFAULT_W
    );
}

#[gpui::test]
fn ui0a_drawer_overlays_below_920_workspace_width_without_squishing_center(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-drawer-overlay");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(919.), px(820.)));
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
        panel.toggle_deliverables(cx);
    });
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let drawer = vcx
        .debug_bounds("drawer-workbench")
        .expect("drawer must render when open");
    assert!(drawer.size.width > px(200.));
    let center = vcx
        .debug_bounds("workspace-center")
        .expect("workspace-center bounds");
    assert!(
        f32::from(center.size.width) >= 910.0,
        "below 920px pre-drawer workspace width, drawer must overlay instead of squishing #workspace-center (got {:?})",
        center.size.width
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_pending_cards_default_collapsed_until_expanded_or_targeted(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-card-collapsed");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-card",
            "sessions": [
                {
                    "id": "r-card",
                    "title": "待拍板主对话",
                    "titled": true,
                    "updated_at": 300,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "card-1",
                            "created_at_ms": 300,
                            "prompt": "请选择执行口径",
                            "impact_boundary": "仅影响本次汇报",
                            "options": [
                                {
                                    "object_id": "opt-1",
                                    "label": "精简版",
                                    "kind": "record",
                                    "extension": "md",
                                    "anchor_summary": "一页摘要"
                                }
                            ],
                            "allow_multi": false
                        }
                    ],
                    "messages": [
                        {
                            "id": "rc-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "整理汇报"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-card", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        vcx.debug_bounds("pending-cards-collapsed-capsule")
            .is_some(),
        "decision card must default to a collapsed capsule above composer"
    );
    assert!(
        vcx.debug_bounds("pending-cards-stack").is_none(),
        "expanded pending-cards-stack must not mount by default before expand or attention target"
    );

    let child_work =
        |work_id: &str,
         root_id: &str,
         state: flowy_agent::ChildWorkState,
         turn_status: flowy_agent::TurnStatus| {
            flowy_agent::ChildWorkSummary {
                work_id: work_id.into(),
                root_session_id: root_id.into(),
                title: "汇报提纲".into(),
                access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                origin: flowy_agent::SessionOrigin::Home,
                workspace_root: None,
                state,
                turn_status,
                contract_revision: None,
                heartbeat: None,
                pending_cards: Vec::new(),
                delivered_artifact_ids: Vec::new(),
                missing_items: Vec::new(),
                objects: Vec::new(),
                verified_passed: false,
                last_stop_handoff: None,
                updated_at: 301,
            }
        };
    let (approval_label, running_label) = panel.update(vcx, |panel, cx| {
        panel.popover_works.current_works = vec![child_work(
            "w-card-1",
            "r-card",
            flowy_agent::ChildWorkState::AwaitingApproval,
            flowy_agent::TurnStatus::WaitingForUser,
        )];
        cx.notify();
        (
            panel.tf("chat.bg_tasks_needs_approval", &[("count", "1")]),
            panel.tf("chat.bg_tasks_this_chat_pill", &[("count", "1")]),
        )
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let pill_visible = |vcx: &mut gpui::VisualTestContext, label: &str| {
        vcx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .any(|el| el.visible())
        })
    };
    assert!(
        !pill_visible(vcx, &approval_label),
        "redundant chat bg-tasks-pill must stay hidden when pending-cards capsule is shown"
    );

    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::BgTasks);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        pill_visible(vcx, &approval_label),
        "bg-tasks-pill trigger anchor must mount while ActivePopover::BgTasks is open"
    );

    panel.update(vcx, |panel, cx| {
        panel.close_all_popovers();
        let plain_id =
            panel.agent.create_router_session().expect("create router");
        panel.open_session(&plain_id, cx);
        panel.surface = StudioSurface::Chat;
        panel.popover_works.current_works = vec![child_work(
            "w-run-1",
            &plain_id,
            flowy_agent::ChildWorkState::Running,
            flowy_agent::TurnStatus::Running,
        )];
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.read_entity(&panel, |p, _| p.surface == StudioSurface::Chat)
            && pill_visible(vcx, &running_label),
        "chat bg-tasks-pill must stay visible when there is no pending-cards slot"
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_work_chat_opens_in_inspector_and_preserves_router_draft(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-work-stage");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        vcx.debug_bounds("work-member-bar").is_none(),
        "Router view must stay spotless with no member switcher bar"
    );

    panel.update(vcx, |panel, cx| {
        panel.agent.clear_active().expect("clear active root");
        panel.set_prompt_text("unbound draft", cx);
        let result = panel.open_message_in_session(
            "w-a-1",
            Some("r-a"),
            Some("w-a-1"),
            flowy_agent::ChatHistoryAnchor::Message {
                kind: None,
                id: "wa1-a1".into(),
            },
            None,
            cx,
        );
        assert_eq!(result, Err("notice.work_cross_root_blocked"));
        assert!(panel.agent.active_session_id().is_none());
        assert_eq!(panel.prompt_text(cx), "unbound draft");
        panel.open_session("r-a", cx);
        panel.set_prompt_text("router draft", cx);
        panel.open_child_work_in_parent(
            "r-a",
            "w-a-1",
            "季度报表核对".into(),
            cx,
        );
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(vcx.debug_bounds("work-member-bar").is_none());
    assert!(vcx.debug_bounds("work-stage-canvas").is_none());
    panel.update(vcx, |panel, cx| {
        assert!(panel.work_stage.active_view.is_router());
        assert!(panel.revision_target.is_none());
        assert_eq!(panel.prompt_text(cx), "router draft");
        assert!(matches!(
            panel.drawer.read(cx).inspected_work.as_ref(),
            Some(crate::drawer::InspectedWork::Session { id, .. }) if id == "w-a-1"
        ));
        let anchor = flowy_agent::ChatHistoryAnchor::Message { kind: None, id: "wa1-a1".into() };
        panel.open_message_in_session("w-a-1", Some("r-a"), Some("w-a-1"), anchor, None, cx).expect("open matching work message");
        assert!(panel.drawer.read(cx).inspector_anchor.is_some());
        assert!(panel.work_stage.active_view.is_router());
        assert!(panel.revision_target.is_none());
        assert!(!panel.open_work_detail("r-b", "w-b-1", "B".into(), cx));
        assert_eq!(panel.prompt_text(cx), "router draft");
    });
    assert!(
        vcx.debug_bounds("markdown-table-scroll").is_some(),
        "the persisted Worker reply should render a native Markdown table"
    );
    assert!(vcx.debug_bounds("markdown-code-wrap").is_none());
    panel.update(vcx, |panel, cx| {
        panel
            .agent
            .simulate_text_delta_for_test("w-a-1", "```rust\nlet count = 2;");
        let updates = panel.agent.drain_updates();
        panel.process_agent_updates(updates, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("markdown-code-wrap").is_some());
    assert!(vcx.debug_bounds("markdown-table-scroll").is_some());
    vcx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some("r-a"),
            "active root session must remain Router r-a while reading child Work"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_missing_explicit_quote_id_does_not_guess_same_text_row(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-quote-missing");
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
        let rows = vec![
            flowy_agent::ChatLine::User {
                message_id: Some("m-1".into()),
                text: "同一段核对结论".into(),
                submission: None,
            },
            flowy_agent::ChatLine::Assistant {
                message_id: Some("m-2".into()),
                text: "已记录".into(),
            },
        ];
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("s-quote".into()),
                flowy_agent::ChatHistory {
                    rows,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            let jumped = feed.focus_quoted_message(
                None,
                Some("deleted-msg-999"),
                "同一段核对结论",
                cx,
            );
            assert!(
                !jumped,
                "explicit missing source_message_id must NOT fall back to matching another row by identical text"
            );
        });
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_cross_root_same_named_work_is_blocked_and_receipt_is_readonly(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-cross-root-receipt");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
        let opened =
            panel.open_work_detail("r-a", "w-b-1", "季度报表核对".into(), cx);
        assert!(
            !opened,
            "same-named work w-b-1 owned by r-b must never open under root r-a"
        );
        assert_eq!(panel.notice, Some("notice.work_cross_root_blocked"));
        assert!(panel.work_stage.active_view.is_router());

        let receipt: flowy_agent::AcceptedMessage =
            serde_json::from_value(serde_json::json!({
                "id": "rcpt-readonly-1",
                "text": "排队中的回执内容",
                "created_at_ms": 1,
                "session_hint": "r-a"
            }))
            .expect("deserialize receipt");
        panel.set_prompt_text("router receipt draft", cx);
        panel.handle_router_work_action(
            crate::router_works::RouterWorkAction::OpenReceiptInspector(Box::new(receipt.clone())),
            cx,
        );
        assert!(panel.work_stage.active_view.is_router());
        assert_eq!(panel.prompt_text(cx), "router receipt draft");
        assert!(matches!(
            panel.drawer.read(cx).inspected_work.as_ref(),
            Some(crate::drawer::InspectedWork::Receipt(r)) if r.id == "rcpt-readonly-1"
        ));
        panel.open_receipt_in_main_stage(receipt, cx);
        let caps = panel.active_work_capabilities();
        assert!(caps.is_readonly_receipt);
        assert!(!caps.can_revise);
        assert!(!caps.can_stop);
        assert!(!caps.can_resolve_card);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("work-stage-receipt-readonly").is_some(),
        "read-only receipt must render read-only canvas without action controls"
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_historical_anchor_draft_unread_turns_and_quote_return_survive_work_visit_and_writeback(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-anchor-writeback");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));

    let mut many_turns = Vec::new();
    let mut many_roles = Vec::new();
    for i in 1..=24 {
        many_turns.push(flowy_agent::ChatLine::User {
            message_id: Some(format!("m-u-{i}")),
            text: format!(
                "历史第 {i} 轮问题：请核对本季度各区域交付清单与核算口径。"
            ),
            submission: None,
        });
        many_roles.push(flowy_agent::ChatLineRole::User);
        many_turns.push(flowy_agent::ChatLine::Assistant {
            message_id: Some(format!("m-a-{i}")),
            text: format!(
                "历史第 {i} 轮回复：已完成第 {i} 轮口径核对与归档说明，无异常缺漏。"
            ),
        });
        many_roles.push(flowy_agent::ChatLineRole::PublicReply);
    }

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
        panel.fill_prompt("总管未发草稿-必须保留", cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: many_turns.clone(),
                    roles: many_roles.clone(),
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            // Row index 6 is User Turn #4 ("m-u-4").
            feed.set_historical_scroll_anchor(6, 12.0, cx);
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Enter child Work while Router holds historical Turn #4 anchor & unsent draft.
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-a",
            "w-a-1",
            "季度报表核对".into(),
            cx,
        ));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Background Work writeback streams into Router (2 streaming deltas of 1 writeback turn).
    panel.update(vcx, |panel, cx| {
        let mut with_wb = many_turns.clone();
        let mut roles_wb = many_roles.clone();
        with_wb.push(flowy_agent::ChatLine::Assistant {
            message_id: Some("wb-1".into()),
            text: "工单回写：片段1".into(),
        });
        roles_wb.push(flowy_agent::ChatLineRole::PublicReply);
        let wb_ix = with_wb.len() - 1;
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: with_wb.clone(),
                    roles: roles_wb.clone(),
                    streaming: Some(wb_ix),
                    status: flowy_agent::TurnStatus::Running,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            // Second streaming delta mutates the same writeback message (must NOT double-count!).
            if let Some(flowy_agent::ChatLine::Assistant { text, .. }) =
                with_wb.last_mut()
            {
                text.push_str(" + 片段2完整回写");
            }
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: with_wb,
                    roles: roles_wb,
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        // Return to Router from Work view.
        panel.return_to_router_stage(cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.prompt_text(cx),
            "总管未发草稿-必须保留",
            "Router unsent draft must survive Work visit and return"
        );
        let feed = panel.feed.read(cx);
        let anchor = feed.reading_anchor_snapshot();
        assert!(
            !anchor.follow_bottom,
            "background writeback must NOT force follow_bottom back to true"
        );
        assert_eq!(
            anchor.unread_turns, 1,
            "streaming deltas of 1 background writeback must count as exactly 1 unread turn"
        );
        assert_eq!(
            feed.first_visible_stable_message_id().as_deref(),
            Some("m-u-4"),
            "first visible historical message ID must stay pinned to Turn #4 (m-u-4)"
        );
        let drift = (f32::from(feed.first_visible_offset().offset_in_item)
            - 12.0)
            .abs();
        assert!(
            drift <= 1.0,
            "historical offset drift must stay <= 1px, got {drift}"
        );
    });
    assert!(
        vcx.debug_bounds("chat-unread-pill").is_some(),
        "unread turns floating pill must render while scrolled up"
    );

    // Quote jump to Turn #1, verify return pill, then return to Turn #4 & jump to latest.
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(feed.focus_quoted_message(None, Some("m-u-1"), "", cx));
        });
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_some(),
        "quote return capsule must mount after quote jump"
    );
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(feed.return_to_quote_origin(cx));
            assert_eq!(
                feed.first_visible_stable_message_id().as_deref(),
                Some("m-u-4")
            );
            feed.jump_to_latest(cx);
            assert!(feed.reading_anchor_snapshot().follow_bottom);
            assert_eq!(feed.reading_anchor_snapshot().unread_turns, 0);
        });
    });

    // Layered Escape: popover -> workbench drawer -> Work stage back to Router.
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-a",
            "w-a-1",
            "季度报表核对".into(),
            cx,
        ));
        panel.toggle_deliverables(cx);
        panel.open_popover(ActivePopover::ModelMenu);
        assert!(panel.dismiss_top_studio_layer(cx));
        assert_eq!(panel.popover, ActivePopover::None);
        assert!(panel.drawer.read(cx).is_open());
        assert!(panel.dismiss_top_studio_layer(cx));
        assert!(!panel.drawer.read(cx).is_open());
        assert!(panel.work_stage.is_active());
        assert!(panel.dismiss_top_studio_layer(cx));
        assert!(panel.work_stage.active_view.is_router());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0a_resize_across_920_threshold_never_thrashes_drawer_state(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0a-resize-no-thrash");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
        panel.toggle_deliverables(cx);
    });
    for &(w, expect_overlay) in &[
        (1390.0_f32, false),
        (1040.0_f32, false),
        (1039.0_f32, false),
        (1000.0_f32, false),
        (920.0_f32, false),
        (919.0_f32, true),
        (900.0_f32, true),
        (920.0_f32, false),
        (1040.0_f32, false),
    ] {
        vcx.simulate_resize(size(px(w), px(820.)));
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let center = vcx.debug_bounds("workspace-center").expect("chat");
        let drawer = vcx.debug_bounds("drawer-workbench").expect("drawer");
        if !expect_overlay {
            assert!(center.right() <= drawer.left() + px(1.), "overlap at {w}");
            assert!(center.size.width >= px(420.));
        }
        vcx.read_entity(&panel, |panel, cx| {
            assert!(
                panel.drawer.read(cx).is_open(),
                "drawer must stay open without thrash at width {w}"
            );
            assert_eq!(
                crate::drawer::should_drawer_overlay(panel.workspace_width_px),
                expect_overlay,
                "overlay predicate mismatch at workspace width {w} (measured={})",
                panel.workspace_width_px
            );
        });
    }
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn build_24_turn_history()
-> (Vec<flowy_agent::ChatLine>, Vec<flowy_agent::ChatLineRole>) {
    let mut rows = Vec::new();
    let mut roles = Vec::new();
    for i in 1..=24 {
        rows.push(flowy_agent::ChatLine::User {
            message_id: Some(format!("m-u-{i}")),
            text: format!(
                "历史第 {i} 轮问题：请核对本季度各区域交付清单与核算口径。"
            ),
            submission: None,
        });
        roles.push(flowy_agent::ChatLineRole::User);
        rows.push(flowy_agent::ChatLine::Assistant {
            message_id: Some(format!("m-a-{i}")),
            text: format!(
                "历史第 {i} 轮回复：已完成第 {i} 轮口径核对与归档说明，无异常缺漏。"
            ),
        });
        roles.push(flowy_agent::ChatLineRole::PublicReply);
    }
    (rows, roles)
}

#[gpui::test]
fn r3_quote_return_rejects_deleted_or_replaced_and_handles_prepend_roundtrip(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r3-quote-return");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    let (rows, roles) = build_24_turn_history();
    let sentinel_focus = vcx.update(|window, cx| {
        let h = cx.focus_handle();
        h.focus(window, cx);
        h
    });

    let load_and_anchor_turn4 =
        |panel: &gpui::Entity<StudioPanel>,
         vcx: &mut gpui::VisualTestContext,
         r: &[flowy_agent::ChatLine],
         rl: &[flowy_agent::ChatLineRole]| {
            panel.update(vcx, |panel, cx| {
                panel.open_session("r-a", cx);
                panel.emit_notice(None, cx);
                panel.feed.update(cx, |feed, cx| {
                    feed.sync_history(
                        Some("r-a".into()),
                        flowy_agent::ChatHistory {
                            rows: r.to_vec(),
                            roles: rl.to_vec(),
                            status: flowy_agent::TurnStatus::Completed,
                            ..flowy_agent::ChatHistory::default()
                        },
                        cx,
                    );
                    feed.set_historical_scroll_anchor(6, 12.0, cx);
                });
            });
            for _ in 0..3 {
                vcx.run_until_parked();
                vcx.update(|w, cx| w.draw(cx).clear(cx));
            }
        };

    // 1. Delete origin m-u-4 -> return must fail, emit notice, stay on m-u-1, no focus steal.
    load_and_anchor_turn4(&panel, vcx, &rows, &roles);
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(feed.focus_quoted_message(None, Some("m-u-1"), "", cx));
            let mut deleted = rows.clone();
            let mut deleted_roles = roles.clone();
            deleted.remove(6);
            deleted_roles.remove(6);
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: deleted,
                    roles: deleted_roles,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
    });
    vcx.update(|w, cx| {
        sentinel_focus.focus(w, cx);
        w.draw(cx).clear(cx);
    });
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(
                !feed.return_to_quote_origin(cx),
                "deleted explicit quote-return origin must fail instead of clamping/reusing row_id"
            );
            assert_eq!(
                feed.first_visible_stable_message_id().as_deref(),
                Some("m-u-1"),
                "failed return must stay on m-u-1"
            );
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );
    assert_eq!(
        vcx.update(|w, cx| w.focused(cx)),
        Some(sentinel_focus.clone())
    );

    // 2. Same-position same-text replacement with different explicit ID -> must reject.
    load_and_anchor_turn4(&panel, vcx, &rows, &roles);
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(feed.focus_quoted_message(None, Some("m-u-1"), "", cx));
            let mut replaced = rows.clone();
            if let flowy_agent::ChatLine::User { message_id, .. } =
                &mut replaced[6]
            {
                *message_id = Some("m-u-4-replaced".into());
            }
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: replaced,
                    roles: roles.clone(),
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
    });
    vcx.update(|w, cx| {
        sentinel_focus.focus(w, cx);
        w.draw(cx).clear(cx);
    });
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(
                !feed.return_to_quote_origin(cx),
                "same-position same-text replacement with different ID must fail"
            );
            assert_eq!(
                feed.first_visible_stable_message_id().as_deref(),
                Some("m-u-1")
            );
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );
    assert_eq!(vcx.update(|w, cx| w.focused(cx)), Some(sentinel_focus));

    // 3. ID-less row replaced at same position (changed text) -> must reject.
    let idless: Vec<flowy_agent::ChatLine> = (0..12)
        .map(|i| flowy_agent::ChatLine::User {
            message_id: None,
            text: format!("无ID消息-{i}"),
            submission: None,
        })
        .collect();
    panel.update(vcx, |panel, cx| {
        panel.emit_notice(None, cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("s-idless".into()),
                flowy_agent::ChatHistory {
                    rows: idless.clone(),
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.set_historical_scroll_anchor(4, 10.0, cx);
            assert!(feed.focus_quoted_message(None, None, "无ID消息-0", cx));
            let mut mutated = idless.clone();
            mutated[4] = flowy_agent::ChatLine::User {
                message_id: None,
                text: "无ID消息-4-已替换".into(),
                submission: None,
            };
            feed.sync_history(
                Some("s-idless".into()),
                flowy_agent::ChatHistory {
                    rows: mutated,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            assert!(
                !feed.return_to_quote_origin(cx),
                "ID-less row with changed content must not match reused row_id"
            );
            assert_eq!(feed.first_visible_offset().item_ix, 0);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );

    // 3b. ID-less row deleted then re-inserted with identical text gets a fresh row_id -> must reject.
    panel.update(vcx, |panel, cx| {
        panel.emit_notice(None, cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("s-idless-reinsert".into()),
                flowy_agent::ChatHistory {
                    rows: idless.clone(),
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.set_historical_scroll_anchor(4, 10.0, cx);
            assert!(feed.focus_quoted_message(None, None, "无ID消息-0", cx));
            let mut removed = idless.clone();
            removed.remove(4);
            feed.sync_history(
                Some("s-idless-reinsert".into()),
                flowy_agent::ChatHistory {
                    rows: removed,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.sync_history(
                Some("s-idless-reinsert".into()),
                flowy_agent::ChatHistory {
                    rows: idless.clone(),
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            assert!(
                !feed.return_to_quote_origin(cx),
                "deleted-and-reinserted ID-less row with identical text must not match stale row_id"
            );
            assert_eq!(feed.first_visible_offset().item_ix, 0);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );

    // 4. Prepend older turn + normal roundtrip -> lands on m-u-4 within <= 1.0 logical px.
    load_and_anchor_turn4(&panel, vcx, &rows, &roles);
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            assert!(feed.focus_quoted_message(None, Some("m-u-1"), "", cx));
            let mut prepended = vec![
                flowy_agent::ChatLine::User {
                    message_id: Some("m-u-0".into()),
                    text: "更早第 0 轮问题".into(),
                    submission: None,
                },
                flowy_agent::ChatLine::Assistant {
                    message_id: Some("m-a-0".into()),
                    text: "更早第 0 轮回复".into(),
                },
            ];
            let mut prepended_roles = vec![
                flowy_agent::ChatLineRole::User,
                flowy_agent::ChatLineRole::PublicReply,
            ];
            prepended.extend(rows.clone());
            prepended_roles.extend(roles.clone());
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: prepended,
                    roles: prepended_roles,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            assert!(feed.return_to_quote_origin(cx));
        });
    });
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
    vcx.read_entity(&panel, |panel, cx| {
        let feed = panel.feed.read(cx);
        assert_eq!(
            feed.first_visible_stable_message_id().as_deref(),
            Some("m-u-4")
        );
        let drift = (f32::from(feed.first_visible_offset().offset_in_item)
            - 12.0)
            .abs();
        assert!(drift <= 1.0, "prepended return drift {drift} > 1.0px");
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn supp_unread_pill_notifies_first_reply_after_scroll_up_without_stream_double_count(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("supp-unread-first-reply");
    seed_multi_root_same_named_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        )
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    let (mut rows, mut roles) = build_24_turn_history();
    rows.push(flowy_agent::ChatLine::User {
        message_id: Some("m-u-25".into()),
        text: "新发送的问题，随后上滚看旧记录".into(),
        submission: None,
    });
    roles.push(flowy_agent::ChatLineRole::User);
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-a", cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: rows.clone(),
                    roles: roles.clone(),
                    status: flowy_agent::TurnStatus::Running,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.set_historical_scroll_anchor(0, 0.0, cx);
        });
    });
    for _ in 0..2 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
    rows.push(flowy_agent::ChatLine::Assistant {
        message_id: Some("m-a-25".into()),
        text: "首段回复".into(),
    });
    roles.push(flowy_agent::ChatLineRole::PublicReply);
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows: rows.clone(),
                    roles: roles.clone(),
                    streaming: Some(rows.len() - 1),
                    status: flowy_agent::TurnStatus::Running,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
    });
    for _ in 0..2 {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
    assert_eq!(
        vcx.read_entity(&panel, |p, cx| p
            .feed
            .read(cx)
            .reading_anchor_snapshot()
            .unread_turns),
        1,
        "first assistant reply after scroll-up must increment unread_turns to 1"
    );
    assert!(vcx.debug_bounds("chat-unread-pill").is_some());

    if let Some(flowy_agent::ChatLine::Assistant { text, .. }) = rows.last_mut()
    {
        text.push_str(" + 续写完成");
    }
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("r-a".into()),
                flowy_agent::ChatHistory {
                    rows,
                    roles,
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
    });
    assert_eq!(
        vcx.read_entity(&panel, |p, cx| p
            .feed
            .read(cx)
            .reading_anchor_snapshot()
            .unread_turns),
        1,
        "streaming continuation of the same reply must not double-count"
    );

    // First-ever turn [User] -> [User, Assistant] (0 -> 1 replies) while scrolled up.
    panel.update(vcx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("s-first-turn".into()),
                flowy_agent::ChatHistory {
                    rows: vec![flowy_agent::ChatLine::User {
                        message_id: Some("ft-u1".into()),
                        text: "首轮问题".into(),
                        submission: None,
                    }],
                    roles: vec![flowy_agent::ChatLineRole::User],
                    status: flowy_agent::TurnStatus::Running,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.set_historical_scroll_anchor(0, 0.0, cx);
            feed.sync_history(
                Some("s-first-turn".into()),
                flowy_agent::ChatHistory {
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            message_id: Some("ft-u1".into()),
                            text: "首轮问题".into(),
                            submission: None,
                        },
                        flowy_agent::ChatLine::Assistant {
                            message_id: Some("ft-a1".into()),
                            text: "首轮回复".into(),
                        },
                    ],
                    roles: vec![
                        flowy_agent::ChatLineRole::User,
                        flowy_agent::ChatLineRole::PublicReply,
                    ],
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            assert_eq!(
                feed.reading_anchor_snapshot().unread_turns,
                1,
                "[User] -> [User, Assistant] (0 -> 1 replies) must notify when scrolled up"
            );
        });
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn supp_round4_anchor_settled_across_view_decision_and_revision_paths(
    cx: &mut TestAppContext,
) {
    enum Path {
        ViewOnly,
        DecisionCard,
        Revision,
    }
    let (rows, roles) = build_24_turn_history();
    for (tag, path) in [
        ("view", Path::ViewOnly),
        ("decision", Path::DecisionCard),
        ("revision", Path::Revision),
    ] {
        let root =
            crate::test_support::temp_test_path(&format!("supp-r4-{tag}"));
        if matches!(path, Path::DecisionCard) {
            let sessions = root.join("sessions");
            std::fs::create_dir_all(&sessions).unwrap();
            let mut seeded_messages = Vec::with_capacity(48);
            for i in 1..=24 {
                seeded_messages.push(serde_json::json!({
                    "id": format!("m-u-{i}"),
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": format!("历史第 {i} 轮问题：请核对本季度各区域交付清单与核算口径。")
                    }],
                    "source": {"kind": "user"}
                }));
                seeded_messages.push(serde_json::json!({
                    "id": format!("m-a-{i}"),
                    "role": "assistant",
                    "content": [{
                        "type": "text",
                        "text": format!("历史第 {i} 轮回复：已完成第 {i} 轮口径核对与归档说明，无异常缺漏。")
                    }],
                    "source": {"kind": "model", "provider": "mock", "model": "mock"}
                }));
            }
            std::fs::write(
                sessions.join("history.json"),
                serde_json::json!({
                    "active": "r-a",
                    "sessions": [{
                        "id": "r-a",
                        "title": "项目 A 主对话",
                        "titled": true,
                        "updated_at": 200,
                        "role": "router",
                        "origin": { "kind": "home" },
                        "status": {"kind": "waiting_for_user"},
                        "card_origins": { "card-r4-1": "m-u-24" },
                        "submission_scopes": {
                            "m-u-24": { "origin": { "kind": "home" } }
                        },
                        "pending_cards": [{
                            "kind": "disambiguation",
                            "card_id": "card-r4-1",
                            "created_at_ms": 200,
                            "prompt": "请选择汇报口径",
                            "impact_boundary": "仅本次汇报",
                            "options": [{
                                "object_id": "opt-1",
                                "label": "精简版",
                                "kind": "record",
                                "extension": "md",
                                "anchor_summary": "一页摘要"
                            }],
                            "allow_multi": false
                        }],
                        "messages": seeded_messages
                    }]
                })
                .to_string(),
            )
            .unwrap();
        } else {
            seed_multi_root_same_named_works(&root);
        }
        let store_root = root.clone();
        let (panel, vcx) = cx.add_window_view(move |window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        vcx.simulate_resize(size(px(1240.), px(820.)));
        panel.update(vcx, |panel, cx| {
            while panel.agent.is_initializing() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panel.open_session("r-a", cx);
            if matches!(path, Path::DecisionCard)
                && let Some(anchor) = panel.history_window.oldest_anchor.clone()
            {
                // Default initial window shows the latest 20 turns (5..=24);
                // page older once so Turn #4 (`m-u-4`) is loaded before pinning.
                super::super::history_paging::handle_history_page_request(
                    panel,
                    crate::feed::HistoryPageRequest::LoadOlder { anchor },
                    cx,
                );
            }
            panel.feed.update(cx, |feed, cx| {
                if !matches!(path, Path::DecisionCard) {
                    feed.sync_history(
                        Some("r-a".into()),
                        flowy_agent::ChatHistory {
                            rows: rows.clone(),
                            roles: roles.clone(),
                            status: flowy_agent::TurnStatus::Completed,
                            ..flowy_agent::ChatHistory::default()
                        },
                        cx,
                    );
                }
                let target_ix = if matches!(path, Path::DecisionCard) {
                    feed.test_lines()
                        .iter()
                        .position(|l| {
                            matches!(
                                l,
                                flowy_agent::ChatLine::User {
                                    message_id: Some(id),
                                    ..
                                } if id == "m-u-4"
                            )
                        })
                        .expect("m-u-4 loaded after paging older")
                } else {
                    6
                };
                feed.set_historical_scroll_anchor(target_ix, 12.0, cx);
            });
        });
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        match path {
            Path::ViewOnly => {
                panel.update(vcx, |panel, cx| {
                    assert!(panel.open_work_in_main_stage(
                        "r-a",
                        "w-a-1",
                        "季度报表核对".into(),
                        cx,
                    ));
                });
                vcx.update(|w, cx| w.draw(cx).clear(cx));
                panel.update(vcx, StudioPanel::return_to_router_stage);
            }
            Path::DecisionCard => {
                let draft_text = "第4轮未发原稿-拍板不得丢失";
                panel.update(vcx, |panel, cx| {
                    panel.agent.bind_opus_for_test("r-a").unwrap();
                    assert_eq!(
                        panel.agent.session_pending_cards("r-a").len(),
                        1,
                        "seeded real session must expose card-r4-1 before submit"
                    );
                    assert_eq!(
                        panel
                            .feed
                            .read(cx)
                            .first_visible_stable_message_id()
                            .as_deref(),
                        Some("m-u-4"),
                        "Turn #4 anchor must load from the real 24-turn session"
                    );
                    panel.fill_prompt(draft_text, cx);
                    panel.pending_cards_expanded = true;
                    cx.notify();
                });
                for _ in 0..2 {
                    vcx.run_until_parked();
                    vcx.update(|w, cx| w.draw(cx).clear(cx));
                }
                assert!(vcx.debug_bounds("pending-cards-stack").is_some());
                let expected_focus = vcx.update(|window, cx| {
                    let fh = panel.read(cx).prompt.read(cx).focus_handle(cx);
                    fh.focus(window, cx);
                    fh
                });
                panel.update(vcx, |panel, cx| {
                    panel.handle_pending_card_action(
                        crate::pending_card::PendingCardAction::ResolveCard {
                            session_id: "r-a".into(),
                            root_session_id: "r-a".into(),
                            card_id: "card-r4-1".into(),
                            selection:
                                flowy_agent::CardSelection::Disambiguate {
                                    object_ids: vec!["opt-1".into()],
                                },
                        },
                        cx,
                    );
                });
                let deadline = std::time::Instant::now()
                    + flowy_core::test_wait_timeout(
                        std::time::Duration::from_secs(5),
                    );
                loop {
                    vcx.run_until_parked();
                    vcx.update(|w, cx| w.draw(cx).clear(cx));
                    let done = vcx.read_entity(&panel, |panel, cx| {
                        panel.agent.session_pending_cards("r-a").is_empty()
                            && !panel
                                .work_actions
                                .read(cx)
                                .is_session_resolving("r-a")
                    });
                    if done || std::time::Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                vcx.read_entity(&panel, |panel, cx| {
                    assert!(
                        panel.agent.session_pending_cards("r-a").is_empty(),
                        "card-r4-1 must be resolved in agent state"
                    );
                    assert!(
                        !panel
                            .work_actions
                            .read(cx)
                            .is_session_resolving("r-a"),
                        "card-r4-1 resolution task must have finished"
                    );
                    assert_eq!(
                        panel.agent.apply_card_action(
                            flowy_agent::CardAction::ResolveCard {
                                session_id: "r-a".into(),
                                card_id: "card-r4-1".into(),
                                selection:
                                    flowy_agent::CardSelection::Disambiguate {
                                        object_ids: vec!["opt-1".into()],
                                    },
                            }
                        ),
                        Err("notice.card_not_found"),
                        "re-resolving card-r4-1 must report card_not_found"
                    );
                    assert_eq!(
                        panel.notice, None,
                        "valid decision submit must not emit an error notice"
                    );
                    assert_eq!(
                        super::visible_prompt(panel, cx),
                        draft_text,
                        "unsent Router draft must survive real decision submit"
                    );
                });
                assert!(
                    vcx.debug_bounds("pending-cards-stack").is_none(),
                    "resolved pending-cards-stack must disappear after refresh"
                );
                assert_eq!(
                    vcx.update(|w, cx| w.focused(cx)),
                    Some(expected_focus),
                    "real decision submit must not steal editor focus"
                );
            }
            Path::Revision => {
                let rev_calls =
                    std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let rev_ref = rev_calls.clone();
                panel.update(vcx, |panel, cx| {
                    panel.agent.bind_opus_for_test("r-a").unwrap();
                    panel.revision_dispatch_observer =
                        Some(std::sync::Arc::new(move |_, wid, _, _| {
                            rev_ref.fetch_add(
                                1,
                                std::sync::atomic::Ordering::SeqCst,
                            );
                            gpui::Task::ready(Ok(
                                flowy_agent::DispatchWorkResult {
                                    work_id: wid.to_owned(),
                                    receipt_id: "rcpt-r4-rev".into(),
                                    status: "queued".into(),
                                    access_mode:
                                        flowy_agent::WorkAccessMode::ReadWrite,
                                    deduplicated: false,
                                },
                            ))
                        }));
                    while panel.agent.is_initializing() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    assert!(panel.open_work_in_main_stage(
                        "r-a",
                        "w-a-1",
                        "季度报表核对".into(),
                        cx,
                    ));
                });
                vcx.update(|w, cx| w.draw(cx).clear(cx));
                panel.update(vcx, |panel, cx| {
                    panel.fill_prompt("补充第 2 节交付口径", cx);
                    panel.send_prompt(cx);
                });
                for _ in 0..3 {
                    vcx.run_until_parked();
                    vcx.update(|w, cx| w.draw(cx).clear(cx));
                }
                assert_eq!(
                    rev_calls.load(std::sync::atomic::Ordering::SeqCst),
                    1,
                    "revision path must actually dispatch once"
                );
                vcx.read_entity(&panel, |panel, _| {
                    assert!(matches!(
                        panel.work_stage.revisions.phase("r-a", "w-a-1"),
                        Some(crate::work_stage::WorkRevisionPhase::Accepted {
                            ..
                        })
                    ));
                });
                panel.update(vcx, StudioPanel::return_to_router_stage);
            }
        }
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
        vcx.read_entity(&panel, |panel, cx| {
            let feed = panel.feed.read(cx);
            assert_eq!(
                feed.first_visible_stable_message_id().as_deref(),
                Some("m-u-4"),
                "path={tag}: Turn #4 anchor message ID drifted"
            );
            let drift =
                (f32::from(feed.first_visible_offset().offset_in_item) - 12.0)
                    .abs();
            assert!(
                drift <= 1.0,
                "path={tag}: Turn #4 layout-settled offset drift {drift} > 1.0px"
            );
        });
        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
