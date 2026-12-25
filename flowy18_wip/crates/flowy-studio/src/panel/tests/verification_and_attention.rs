use super::super::*;
use super::{open_panel, submission_panel};
use gpui::{AppContext, TestAppContext, VisualTestContext};
use gpui_kit::test::TestQueryExt;

#[gpui::test]
fn override_delivery_writes_audit_chain_and_persists_badge_across_reopen(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "override-persist");
    let (session_id, report_id) = panel.update(cx, |panel, cx| {
        let session_id = panel.agent.create_home_session().unwrap();
        panel.open_session(&session_id, cx);
        let workspace =
            root.join("sessions").join("workspaces").join(&session_id);
        let output_dir = workspace.join("outputs/submission-override-test");
        std::fs::create_dir_all(&output_dir).unwrap();
        let deck = output_dir.join("deck.pptx");
        std::fs::write(
            &deck,
            include_bytes!("../../../examples/fixtures/preview/sample.pptx"),
        )
        .unwrap();

        let gate =
            flowy_agent::delivery::DeliveryStore::new(root.join("delivery"));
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
        assert!(!report.ok);

        panel.confirm_override_for_session(
            &session_id,
            &report.id,
            "outputs/submission-override-test/deck.pptx",
            cx,
        );
        (session_id, report.id)
    });
    let _ = report_id;
    cx.run_until_parked();
    let artifact_id = panel.read_with(cx, |panel, _| {
        assert_eq!(panel.notice, None);
        panel
            .agent
            .chat_history()
            .rows
            .iter()
            .find_map(|line| {
                if let flowy_agent::ChatLine::Artifact { artifact_id } = line {
                    Some(artifact_id.clone())
                } else {
                    None
                }
            })
            .expect("override delivery appends artifact card")
    });

    let events =
        std::fs::read_to_string(root.join("delivery/events.jsonl")).unwrap();
    let blocked_pos = events.find("deliver_blocked").expect("blocked event");
    let override_pos = events.find("deliver_override").expect("override event");
    let deliver_pos = events.find("\"deliver\"").expect("deliver event");
    assert!(blocked_pos < override_pos && override_pos < deliver_pos);

    drop(panel);
    super::close_test_windows(cx);

    // Reopen over the same root and confirm both the artifact record and
    // the override marker survive restart.
    let reopened = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    reopened.update(cx, |panel, cx| {
        panel.open_session(&session_id, cx);
        let store = panel.agent.artifact_store().unwrap();
        let record = store.get(&artifact_id).unwrap().unwrap();
        assert!(
            panel
                .agent
                .artifact_was_overridden(&record.manifest.receipt.sha256),
            "permanent override mark must survive panel reopen"
        );
        assert!(panel.agent.chat_history().rows.iter().any(|line| {
            matches!(line, flowy_agent::ChatLine::Artifact { artifact_id: id } if id == &artifact_id)
        }));
    });
    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage3_composer_stop_control_stays_reachable_when_bg_workers_active_or_retrying(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("stage3-stop");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-stop",
            "sessions": [
                {
                    "id": "r-stop",
                    "title": "Acknowledge",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-stop-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "深圳天气和新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-weather",
                    "title": "天气任务",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r-stop",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "uw-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "查天气"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-news",
                    "title": "新闻任务",
                    "titled": true,
                    "updated_at": 120,
                    "role": "worker",
                    "root_session_id": "r-stop",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "un-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "查新闻"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    // Seed two Retrying/Queued receipts while the foreground Router itself is Idle.
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    let r_news = queue
        .accept_strict("w-news", "查今日新闻", Some("req-news"), now)
        .expect("accept news");
    queue
        .take(&r_news.id, "att-n1", now, 5_000)
        .expect("take")
        .expect("claimed");
    queue
        .release(&r_news.id, "att-n1", now, 60_000)
        .expect("retrying");
    let r_weather = queue
        .accept_strict("w-weather", "查深圳天气", Some("req-weather"), now + 1)
        .expect("accept weather");
    queue
        .take(&r_weather.id, "att-w1", now + 1, 5_000)
        .expect("take weather")
        .expect("claimed weather");
    queue
        .release(&r_weather.id, "att-w1", now + 1, 60_000)
        .expect("retrying weather");

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    // Open Router session `r-stop` and verify both background workers appear
    // as stop targets while foreground Router itself is Idle.
    panel.update(cx, |panel, cx| {
        panel.open_session("r-stop", cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-stop"));
        assert_eq!(panel.conversation_stop_targets().len(), 2);
        assert_eq!(
            panel.displayed_stop_targets("r-stop"),
            panel.conversation_stop_targets()
        );
        panel.refresh_board_snapshot(cx);
        assert_eq!(
            panel.displayed_stop_targets("r-stop"),
            panel.conversation_stop_targets()
        );
        panel.stop_turn(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel.active_popup_scope(),
            Some("stop-tasks-popover"),
            "with 2 background tasks, clicking Stop adjacent to Send must open task stop chooser"
        );
        assert!(
            panel.composer.read(cx).is_running(),
            "composer Stop control must stay visible next to Send while bg workers active/retrying"
        );
        assert_eq!(
            panel.agent.receipt_state(&r_news.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
    });

    // Cancel ONLY news, leaving 1 cancellable target (`w-weather`).
    panel.update(cx, |panel, cx| {
        panel.cancel_child_work("r-stop", "w-news", cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_news.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
    });

    // Single remaining target: clicking Stop adjacent to Send stops `w-weather` directly!
    panel.update(cx, |panel, cx| {
        panel.stop_turn(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "with 1 remaining background task, composer Stop must stop it directly even while Router is Idle"
        );
    });

    // Seed two fresh queued receipts and verify explicit `stop_all_conversation_tasks`
    // cancels every remaining item cleanly at once.
    let r_a = queue
        .accept_strict(
            "w-news",
            "批停任务 A",
            Some("req-stop-all-a"),
            now + 60_001,
        )
        .expect("accept a");
    let r_b = queue
        .accept_strict(
            "w-weather",
            "批停任务 B",
            Some("req-stop-all-b"),
            now + 60_002,
        )
        .expect("accept b");
    panel.update(cx, |panel, cx| {
        panel.stop_all_conversation_tasks(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_a.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_b.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s0_repro_cardless_needs_verification_and_cross_session_failure_attention(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-s0-repro-nv");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r1",
            "sessions": [
                {
                    "id": "r1",
                    "title": "搜索深圳天气",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-r1-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "今天的新闻要闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv",
                    "title": "搜集今日新闻要闻",
                    "titled": true,
                    "updated_at": 210,
                    "role": "worker",
                    "root_session_id": "r1",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {
                        "sub-nv": {"kind": "partial", "missing": ["新闻来源校验", "发布时间"]}
                    },
                    "messages": [{
                        "id": "sub-nv",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "r2",
                    "title": "Acknowledge",
                    "titled": true,
                    "updated_at": 150,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-r2-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理今日要闻简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-fail",
                    "title": "整理今日要闻简报任务",
                    "titled": true,
                    "updated_at": 160,
                    "role": "worker",
                    "root_session_id": "r2",
                    "status": {"kind": "error", "message": "upstream 502"},
                    "submission_outcomes": {
                        "sub-fail": {"kind": "failed", "message": "upstream 502"}
                    },
                    "messages": [{
                        "id": "sub-fail",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理今日要闻简报"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    let nv_rcpt = queue
        .accept_strict("w-nv", "抓取今日新闻", Some("req-nv"), now)
        .expect("accept w-nv");
    queue
        .take(&nv_rcpt.id, "att-nv-1", now, 60_000)
        .expect("take w-nv")
        .expect("claimed w-nv");
    queue
        .bury_needs_verification(
            &nv_rcpt.id,
            "抓取公开新闻源中途中断，外部写入状态未知",
            now + 1,
        )
        .expect("bury needs_verification");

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
        panel.open_session("r1", cx);
        panel.refresh_popover_works(cx);
        panel.refresh_board_snapshot(cx);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.update(vcx, |panel, _cx| {
        assert!(
            panel.agent.root_pending_cards("r1").is_empty(),
            "fixture invariant: r1 has no PendingCard"
        );
        // S0 Baseline defect 1: cardless needs_verification makes pill blue Active
        // instead of Attention, even though user sees yellow state.
        let pill = panel
            .router_bg_pill_summary()
            .expect("pill present for active needs_verification work");
        assert_eq!(
            pill.tone,
            crate::router_works::BgPillTone::Attention,
            "baseline bug: cardless needs_verification pill falls back to Active instead of Attention: {pill:?}"
        );
        // S0 Baseline defect 2: session_needs_attention misses dead needs_verification
        // receipt when live TurnStatus is Idle.
        assert!(
            panel.agent.session_needs_attention("r1"),
            "baseline bug: r1 with unsettled needs_verification must report needs_attention"
        );
        // S0 Baseline defect 3: board blocker KPI disagrees across cardless
        // needs_verification and cross-session worker failure.
        assert_eq!(
            panel.board_blocker_count(),
            2,
            "baseline bug: board blocker count should include both r1 (needs_verification) and r2 (failed): {}",
            panel.board_blocker_count()
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ux07_ux08_cardless_reason_legacy_recovery_themes_narrow_keyboard_and_a11y(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-ux07-ux08");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-mixed",
            "sessions": [
                {
                    "id": "r-mixed",
                    "title": "混合恢复与无卡待处理会话",
                    "titled": true,
                    "updated_at": 400,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "messages": [{
                        "id": "u-m-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "帮我同步新闻并生成日报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv-m",
                    "title": "待核实采集分支",
                    "titled": true,
                    "updated_at": 410,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {
                        "sub-nv-m": {"kind": "partial", "missing": ["来源核对", "发布时间"]}
                    },
                    "messages": [{
                        "id": "sub-nv-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "采集公开新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-det-m",
                    "title": "鉴权失败分支",
                    "titled": true,
                    "updated_at": 405,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "error", "message": "401 unauthorized invalid token"},
                    "submission_outcomes": {
                        "sub-det-m": {"kind": "failed", "message": "401 unauthorized invalid token"}
                    },
                    "messages": [{
                        "id": "sub-det-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "读取私有接口"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-ret-m",
                    "title": "瞬时超时分支",
                    "titled": true,
                    "updated_at": 402,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                    "submission_outcomes": {
                        "sub-ret-m": {"kind": "failed", "message": "upstream 502 bad gateway"}
                    },
                    "messages": [{
                        "id": "sub-ret-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "重试拉取数据"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-done-m",
                    "title": "已经完成的任务",
                    "titled": true,
                    "updated_at": 401,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {"sub-done-m": {"kind": "completed"}},
                    "messages": [{
                        "id": "sub-done-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "已完成的请求"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = 1_760_000_000_000_u64;
    let nv_rcpt = queue
        .accept_strict("w-nv-m", "采集公开新闻", Some("req-nvm-1"), now)
        .expect("accept");
    queue
        .take(&nv_rcpt.id, "att-nvm-1", now, 60_000)
        .expect("take")
        .expect("claimed");
    queue
        .record_effect_dispatched(
            &nv_rcpt.id,
            "att-nvm-1",
            flowy_agent::PendingExternalEffect {
                attempt_id: "att-nvm-1".into(),
                call_id: "fixture-effect".into(),
                tool_name: "fixture_write".into(),
                target_summary: String::new(),
                args_hash: String::new(),
                isolated_staging: false,
                outcome: flowy_agent::EffectOutcome::Unknown,
            },
            now,
        )
        .expect("record pending effect");
    queue
        .bury_needs_verification(&nv_rcpt.id, "采集途中中断，写入未知", now + 1)
        .expect("bury");

    let mut window_slot = None;
    let ui = cx.update(|cx| {
        UiContext::new(
            flowy_ui::ThemeOptions {
                mode: flowy_ui::ThemeMode::Light,
                ..flowy_ui::ThemeOptions::default()
            },
            false,
            cx,
        )
    });
    let theme_entity = ui.theme.clone();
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
                        StudioPanel::new(
                            crate::test_support::test_studio_config(root_panel),
                            ui,
                            window,
                            cx,
                        )
                    });
                    *slot = Some(built.clone());
                    built
                },
            )
            .expect("narrow 900x640 window");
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
        panel.open_session("r-mixed", cx);
        panel.refresh_popover_works(cx);
        panel.refresh_board_snapshot(cx);
        let checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = checks.clone();
        panel.agent.set_external_effect_verifier(Some(std::sync::Arc::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            flowy_agent::EffectVerification::Unknown {
                reason: "采集途中中断，写入未知".into(),
            }
        })));
        panel.refresh_chat(cx);
        assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 1);
        for _ in 0..3 {
            panel.process_agent_updates(
                vec![flowy_agent::AgentUpdate::Session { id: "r-mixed".into() }],
                cx,
            );
        }
        assert_eq!(
            checks.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "plain streaming frames should reuse the current attention projection",
        );
        panel.agent.set_external_effect_verifier(None);
        panel.set_prompt_text("keep cardless draft", cx);
        panel.open_task_target("w-done-m", cx);
        assert_eq!(panel.inspected_session_id(cx), Some("w-done-m"));
        assert!(panel.work_stage.active_view.is_router());
        assert!(panel.revision_target.is_none());
        assert!(panel.stale_attention_notice.is_none());
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-mixed"));
        assert_eq!(panel.prompt_text(cx), "keep cardless draft");
        panel.close_drawer_from_host(cx);
        assert_eq!(panel.prompt_text(cx), "keep cardless draft");
        cx.notify();
    });
    draw(&mut vcx);

    // Light theme + 900x640 narrow layout + Role::Alert + legacy waiting + cardless stack.
    let stack_light = vcx
        .debug_bounds("chat-cardless-attention-stack")
        .expect("cardless stack in Light theme");
    assert!(
        stack_light.right() <= gpui::px(900.),
        "cardless stack must not overflow 900px narrow window: {stack_light:?}"
    );
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert_eq!(p.active_attentions.len(), 4);
        assert!(p.active_attentions.iter().any(|i| {
            i.kind == flowy_agent::AttentionKind::LegacyCardlessWaiting
        }));
        let nv_btn_label = p.tf(
            "a11y.attention_reason_titled",
            &[("title", &format!("{} · 待核实采集分支", p.t("chat.status_needs_verification")))],
        );
        let hits = window.find_all_by_label(&nv_btn_label);
        assert!(
            hits.iter().any(gpui_kit::test::ElementSnapshot::visible),
            "a11y reason button must be exposed for needs_verification: {nv_btn_label}"
        );
    });

    // Click "查看原因" on NeedsVerification & Transient Failed; expand details cleanly.
    let (
        nv_reason_bounds,
        ret_reason_bounds,
        blocked_hint,
        revise_label,
        retry_receipt_label,
    ) = vcx.read_entity(&panel, |p, _| {
        let nv_btn = p.tf(
            "a11y.attention_reason_titled",
            &[(
                "title",
                &format!(
                    "{} · 待核实采集分支",
                    p.t("chat.status_needs_verification")
                ),
            )],
        );
        let ret_btn = p.tf(
            "a11y.attention_reason_titled",
            &[(
                "title",
                &format!("{} · 瞬时超时分支", p.t("chat.status_error")),
            )],
        );
        (
            nv_btn,
            ret_btn,
            p.t("chat.attention_blocked_hint"),
            p.t("chat.bg_work_revise"),
            p.t("board.retry_dead_receipt"),
        )
    });
    let nv_rect = vcx.update(|window, _| {
        window
            .find_all_by_label(&nv_reason_bounds)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("nv reason button bounds")
            .bounds()
    });
    vcx.simulate_click(nv_rect.center(), gpui::Modifiers::none());
    draw(&mut vcx);

    // Switch to Dark theme at 900x640, verify layout & expand transient error reason too.
    cx.update(|cx| {
        theme_entity.update(cx, |theme, cx| {
            theme.update(
                flowy_ui::ThemeOptions {
                    mode: flowy_ui::ThemeMode::Dark,
                    ..flowy_ui::ThemeOptions::default()
                },
                false,
                cx,
            );
        });
    });
    draw(&mut vcx);
    let ret_rect = vcx.update(|window, _| {
        window
            .find_all_by_label(&ret_reason_bounds)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("ret reason button bounds")
            .bounds()
    });
    vcx.simulate_click(ret_rect.center(), gpui::Modifiers::none());
    draw(&mut vcx);

    let stack_dark = vcx
        .debug_bounds("chat-cardless-attention-stack")
        .expect("cardless stack in Dark theme");
    assert!(stack_dark.right() <= gpui::px(900.));
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert!(p.theme.dark);
        assert_ne!(blocked_hint, "");
        // Only the transient failure exposes host-allowed 更改 (never NeedsVerification or Deterministic).
        let revise_hits = window
            .find_all_by_label(&revise_label)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(
            revise_hits, 1,
            "only transient failed worker allows revise"
        );
        let retry_hits = window
            .find_all_by_label(&retry_receipt_label)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(retry_hits, 0);
        window.focus_next(cx);
    });
    draw(&mut vcx);

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dismissed_needs_verification_receipt_filters_queue_and_board_across_restart_preserving_journal(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-dismiss-nv-rcpt");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-nv-bug",
            "sessions": [
                {
                    "id": "r-nv-bug",
                    "title": "无卡待核实与失败测试",
                    "titled": true,
                    "updated_at": 600,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-nv-root",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻并同步天气"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv",
                    "title": "抓取今日新闻简报",
                    "titled": true,
                    "updated_at": 610,
                    "role": "worker",
                    "root_session_id": "r-nv-bug",
                    "status": {"kind": "error", "message": "采集途中中断，写入未知"},
                    "submission_outcomes": {
                        "sub-nv": {"kind": "partial", "missing": ["来源核对"]}
                    },
                    "messages": [{
                        "id": "sub-nv",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-other",
                    "title": "同步远程天气数据",
                    "titled": true,
                    "updated_at": 605,
                    "role": "worker",
                    "root_session_id": "r-nv-bug",
                    "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                    "submission_outcomes": {
                        "sub-other": {"kind": "failed", "message": "upstream 502 bad gateway"}
                    },
                    "messages": [{
                        "id": "sub-other",
                        "role": "user",
                        "content": [{"type": "text", "text": "同步远程天气数据"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = 1_760_000_000_000_u64;
    let nv_rcpt = queue
        .accept_strict("w-nv", "抓取今日新闻简报", Some("req-nv-1"), now)
        .expect("accept nv");
    queue
        .take(&nv_rcpt.id, "att-nv-1", now, 60_000)
        .expect("take nv")
        .expect("claimed nv");
    queue
        .record_effect_dispatched(
            &nv_rcpt.id,
            "att-nv-1",
            flowy_agent::PendingExternalEffect {
                attempt_id: "att-nv-1".into(),
                call_id: "c-nv-1".into(),
                tool_name: "fixture_write".into(),
                target_summary: String::new(),
                args_hash: String::new(),
                isolated_staging: false,
                outcome: flowy_agent::EffectOutcome::Unknown,
            },
            now,
        )
        .expect("effect nv");
    queue
        .bury_needs_verification(&nv_rcpt.id, "采集途中中断，写入未知", now + 1)
        .expect("bury nv");

    let open_panel = |cx: &mut TestAppContext| {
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
                        window_bounds: Some(gpui::WindowBounds::Windowed(
                            bounds,
                        )),
                        ..gpui::WindowOptions::default()
                    },
                    move |window, cx| {
                        let built = cx.new(|cx| {
                            StudioPanel::new(
                                crate::test_support::test_studio_config(
                                    root_panel,
                                ),
                                ui,
                                window,
                                cx,
                            )
                        });
                        *slot = Some(built.clone());
                        built
                    },
                )
                .expect("window");
            window_slot = Some(handle);
        });
        let panel = panel_slot.expect("panel");
        let handle = window_slot.expect("window");
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        panel.update(&mut vcx, |panel, cx| {
            while panel.agent.is_initializing() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let updates = panel.agent.drain_updates();
            if !updates.is_empty() {
                panel.process_agent_updates(updates, cx);
            }
            panel.open_session("r-nv-bug", cx);
            panel.sync_receipts();
            panel.refresh_board_snapshot(cx);
            cx.notify();
        });
        vcx.run_until_parked();
        (panel, vcx)
    };

    let (panel, mut vcx) = open_panel(cx);
    let nv_event_key = panel.update(&mut vcx, |panel, cx| {
        let items = panel.agent.session_attention_items("r-nv-bug");
        let nv = items
            .iter()
            .find(|i| i.receipt_id.as_deref() == Some(nv_rcpt.id.as_str()))
            .expect("initial needs_verification receipt attention");
        assert!(
            panel
                .popover_visible_receipts(&[])
                .iter()
                .any(|(r, _)| r.id == nv_rcpt.id),
            "before dismiss: nv receipt appears in queue receipts"
        );
        panel.dismiss_attention("w-nv".into(), nv.event_key.clone(), cx);
        nv.event_key.clone()
    });
    vcx.run_until_parked();

    let assert_nv_filtered = |p: &StudioPanel, phase: &str| {
        assert!(
            p.agent
                .session_attention_items("r-nv-bug")
                .iter()
                .all(|i| i.event_key != nv_event_key),
            "{phase}: dismissed attention key must stay cleared"
        );
        assert!(
            p.agent
                .session_attention_items("r-nv-bug")
                .iter()
                .any(|i| i.owner_session_id == "w-other"),
            "{phase}: sibling failed worker must remain active"
        );
        assert!(
            p.popover_visible_receipts(&[])
                .iter()
                .all(|(r, _)| r.id != nv_rcpt.id),
            "{phase}: dismissed receipt must be filtered from popover receipts"
        );
        assert!(
            p.popover_works
                .current_receipts
                .iter()
                .chain(p.popover_works.other_receipts.iter())
                .all(|(r, _)| r.id != nv_rcpt.id),
            "{phase}: dismissed receipt must not appear in popover snapshot"
        );
        let group = p
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-nv-bug")
            .expect("board group");
        assert!(
            group.branches.iter().all(|b| {
                !matches!(
                    &b.phase,
                    crate::ports::BranchPhase::Queued { receipt_id, .. }
                        if receipt_id == &nv_rcpt.id
                )
            }),
            "{phase}: dismissed receipt must not appear as Queued branch on Board"
        );
    };

    panel.update(&mut vcx, |p, _| {
        assert_nv_filtered(p, "immediately-after-dismiss");
    });

    // Cold restart with fresh AgentHandle & StudioPanel over same isolated root.
    drop(panel);
    drop(vcx);
    super::close_test_windows(cx);
    let (panel2, mut vcx2) = open_panel(cx);
    panel2.update(&mut vcx2, |p, _| {
        assert_nv_filtered(p, "after-cold-restart");
        let raw = queue.all().expect("read acceptance journal");
        assert!(
            raw.iter()
                .any(|r| r.id == nv_rcpt.id && r.needs_verification && r.dead),
            "acceptance journal history must be preserved untouched"
        );
    });

    // A brand-new NeedsVerification receipt on w-nv must highlight again.
    let nv_rcpt_2 = queue
        .accept_strict(
            "w-nv",
            "再次抓取今日新闻简报",
            Some("req-nv-2"),
            now + 10,
        )
        .expect("accept nv2");
    queue
        .take(&nv_rcpt_2.id, "att-nv-2", now + 10, 60_000)
        .expect("take nv2")
        .expect("claimed nv2");
    queue
        .bury_needs_verification(&nv_rcpt_2.id, "第二次写入中断", now + 11)
        .expect("bury nv2");
    panel2.update(&mut vcx2, |p, cx| {
        p.sync_receipts();
        // The journal changed outside the agent pump during startup.
        p.refresh_board_now(cx);
        assert!(
            p.popover_visible_receipts(&[])
                .iter()
                .any(|(r, _)| r.id == nv_rcpt_2.id),
            "new receipt must appear in queue"
        );
        let group = p
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-nv-bug")
            .expect("board group");
        assert!(
            group.branches.iter().any(|b| {
                matches!(
                    &b.phase,
                    crate::ports::BranchPhase::Queued { receipt_id, .. }
                        if receipt_id == &nv_rcpt_2.id
                )
            }),
            "new receipt must highlight on Board"
        );
    });

    drop(vcx2);
    drop(panel2);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn studio_panel_refresh_and_sign_out_manage_verify_summary_projection(
    cx: &mut TestAppContext,
) {
    let (panel, root) = super::open_cold_panel(cx, "verify-summary-signout");
    panel.update(cx, |panel, cx| {
        let seeded = flowy_studio_ports::VerifySummaryProjection {
            run_id: "run-ui-1".into(),
            task_id: "task-ui-1".into(),
            artifact_name: "budget.xlsx".into(),
            artifact_path: "budget.xlsx".into(),
            artifact_sha256_short: "abcdef12".into(),
            freshness: flowy_studio_ports::VerifyReportFreshness::Fresh,
            stale_reason: None,
            checks: vec![flowy_studio_ports::VerifyCheckSummary {
                check_name: "ooxml_zip_valid".into(),
                phase: "L2".into(),
                state: flowy_studio_ports::VerifyCheckState::Passed,
                code: None,
                detail: None,
            }],
            undo_targets: vec![flowy_studio_ports::UndoTargetSummary::new(
                "task-ui-1",
                "budget.xlsx",
                0,
            )],
        };
        panel.feed.update(cx, |feed, cx| {
            feed.set_verify_summary(Some(seeded), cx);
        });
        panel.set_verify_undo_in_flight(true, cx);
        assert!(panel.feed.read(cx).verify_summary().is_some());
        assert!(panel.drawer.read(cx).undo_in_flight);

        panel.prepare_for_sign_out(flowy_agent::LlmConfig::default(), cx);
        assert!(
            panel.feed.read(cx).verify_summary().is_none(),
            "sign-out must clear any visible verification summary banner"
        );
        assert!(
            !panel.drawer.read(cx).undo_in_flight
                && panel.drawer.read(cx).session_undo_targets.is_empty(),
            "sign-out must clear drawer undo state and targets"
        );

        panel.refresh_verify_summary(cx);
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        assert!(
            panel.feed.read(cx).verify_summary().is_none(),
            "cold session without runtime reports must project None after async refresh"
        );
        assert_eq!(panel.drawer.read(cx).session_undo_targets, Vec::new());
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_undo_buttons_emit_host_event_without_preview_and_fence_sessions(
    cx: &TestAppContext,
) {
    use flowy_agent::{
        ChatHistory, ChatLine, FileChangeKind, FileEntry, TurnStatus,
    };
    use flowy_studio_ports::UndoTargetSummary;
    use std::sync::{Arc, Mutex};

    let root = crate::test_support::temp_test_path("drawer-undo-e2e");
    let mut panel_slot = None;
    let mut window_slot = None;
    cx.update(|cx| {
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(
                        gpui::Bounds {
                            origin: gpui::point(gpui::px(0.), gpui::px(0.)),
                            size: gpui::size(gpui::px(1280.), gpui::px(820.)),
                        },
                    )),
                    ..Default::default()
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
                    panel_slot = Some(built.clone());
                    built
                },
            )
            .expect("test window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel");
    let handle = window_slot.expect("window");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);

    let emitted: Arc<Mutex<Vec<StudioEvent>>> =
        Arc::new(Mutex::new(Vec::new()));
    let emitted_sub = Arc::clone(&emitted);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event: &StudioEvent, _| {
            emitted_sub.lock().expect("lock").push(event.clone());
        })
        .detach();
    });

    let (sid_a, sid_b) = panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let sid_a = panel.agent.create_home_session().expect("session A");
        let sid_b = panel.agent.create_home_session().expect("session B");
        panel.open_session(&sid_a, cx);
        // Seed the drawer's active session before injecting undo targets.
        panel.refresh_board_now(cx);
        (sid_a, sid_b)
    });
    // Let `open_session(&sid_a)` finish its initial cold async refresh first.
    vcx.run_until_parked();

    let deliv_path = panel.update(&mut vcx, |panel, cx| {
        let deliv_path = root.join("notes.md").to_string_lossy().into_owned();
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid_a.clone()),
                ChatHistory {
                    rows: vec![
                        ChatLine::FileChanges {
                            files: vec![FileEntry {
                                path: deliv_path.clone(),
                                change: FileChangeKind::Update,
                                added: 1,
                                removed: 0,
                                binary: false,
                            }],
                        },
                        ChatLine::Artifact {
                            artifact_id: "art-undo-1".into(),
                        },
                    ],
                    status: TurnStatus::Completed,
                    ..ChatHistory::default()
                },
                cx,
            );
            feed.set_artifacts(
                vec![crate::library::LibraryItem {
                    id: "art-undo-1".into(),
                    title: "Published Deck".into(),
                    original_name: "deck.pptx".into(),
                    description: String::new(),
                    category: crate::library::Category::Document,
                    date: String::new(),
                    time: String::new(),
                    pending: false,
                    preview: None,
                    size_bytes: Some(512),
                    extension: "pptx".into(),
                    media_type: None,
                    delivered_at_ms: 1,
                    delivered_date: String::new(),
                    delivered_time: String::new(),
                    source_session_id: sid_a.clone(),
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
        });
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_session_undo_targets(
                Some(sid_a.clone()),
                vec![
                    UndoTargetSummary::new("task-deliv", &deliv_path, 3),
                    UndoTargetSummary::new("task-pub", "/work/deck.pptx", 6),
                    UndoTargetSummary::new("task-wal", "team_a/report.md", 11),
                ],
                cx,
            );
        });
        panel.toggle_deliverables(cx);
        cx.notify();
        deliv_path
    });

    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }

    // The blank tab only summarizes recent results. Enter the collection
    // through the same button users click before interacting with Undo.
    assert!(vcx.debug_bounds("drawer-deliv-undo-0").is_none());
    let all_results = vcx
        .debug_bounds("drawer-all-results")
        .expect("blank tab exposes the full collection");
    vcx.simulate_click(all_results.center(), gpui::Modifiers::none());
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    panel.read_with(&vcx, |panel, cx| {
        assert_eq!(
            panel.drawer.read(cx).drawer_deck.active(),
            &crate::drawer::DrawerTabId::Deliverables
        );
    });

    // 1. Clicking deliverable row Undo emits StudioEvent::UndoVerifiedMutation
    //    WITHOUT triggering file preview click propagation.
    emitted.lock().expect("lock").clear();
    let deliv_undo = vcx
        .debug_bounds("drawer-deliv-undo-0")
        .expect("deliverable undo button rendered");
    vcx.simulate_click(deliv_undo.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    panel.read_with(&vcx, |panel, cx| {
        assert_eq!(
            panel.drawer.read(cx).preview_state.file,
            None,
            "clicking deliverable Undo must not open file preview ({deliv_path})"
        );
    });
    let events_step1 = emitted.lock().expect("lock").clone();
    assert!(
        matches!(
            events_step1.as_slice(),
            [StudioEvent::UndoVerifiedMutation {
                session_id,
                run_id,
                task_id,
                target_wal_seq: 3,
            }] if session_id == &sid_a && run_id.is_empty() && task_id == "task-deliv"
        ),
        "unexpected events after clicking deliverable Undo: {events_step1:?}"
    );

    // 2. Clicking published artifact Undo emits StudioEvent::UndoVerifiedMutation
    //    WITHOUT firing PreviewArtifact.
    emitted.lock().expect("lock").clear();
    let pub_undo = vcx
        .debug_bounds("drawer-art-undo-0")
        .expect("published artifact undo button rendered");
    vcx.simulate_click(pub_undo.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(matches!(
        emitted.lock().expect("lock").as_slice(),
        [StudioEvent::UndoVerifiedMutation {
            session_id,
            run_id,
            task_id,
            target_wal_seq: 6,
        }] if session_id == &sid_a && run_id.is_empty() && task_id == "task-pub"
    ));

    // 3. Clicking unmatched WAL fallback row Undo emits StudioEvent::UndoVerifiedMutation.
    emitted.lock().expect("lock").clear();
    let wal_undo = vcx
        .debug_bounds("drawer-wal-undo-0")
        .expect("unmatched WAL fallback undo button rendered");
    vcx.simulate_click(wal_undo.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(matches!(
        emitted.lock().expect("lock").as_slice(),
        [StudioEvent::UndoVerifiedMutation {
            session_id,
            run_id,
            task_id,
            target_wal_seq: 11,
        }] if session_id == &sid_a && run_id.is_empty() && task_id == "task-wal"
    ));

    // 4. Setting undo_in_flight suppresses duplicate clicks in the drawer.
    emitted.lock().expect("lock").clear();
    panel.update(&mut vcx, |panel, cx| {
        panel.set_verify_undo_in_flight(true, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let busy_undo = vcx
        .debug_bounds("drawer-wal-undo-0")
        .expect("busy WAL undo button still painted");
    vcx.simulate_click(busy_undo.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        emitted.lock().expect("lock").is_empty(),
        "undo_in_flight must suppress duplicate drawer undo clicks"
    );

    // 5. Switching sessions while an async refresh for Session A is in flight
    //    synchronously clears Session A's undo targets and in-flight state,
    //    discards Session A's late completion, and renders zero stale Session A
    //    undo buttons on Session B.
    panel.update(&mut vcx, |panel, cx| {
        panel.refresh_verify_summary(cx);
        panel.open_session(&sid_b, cx);
        panel.toggle_deliverables(cx);
        // Check the actual collection on B, where stale controls could render.
        panel.drawer.update(cx, |drawer, cx| {
            drawer
                .open_drawer_tab(crate::drawer::DrawerTabId::Deliverables, cx);
        });
        cx.notify();
    });
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    panel.read_with(&vcx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.session_undo_targets.is_empty(),
            "switching sessions must clear prior session undo targets"
        );
        assert_eq!(
            drawer.drawer_deck.active(),
            &crate::drawer::DrawerTabId::Deliverables
        );
        assert!(
            !drawer.undo_in_flight,
            "switching sessions must clear prior session undo_in_flight"
        );
    });
    assert!(vcx.debug_bounds("drawer-wal-undo-0").is_none());
    assert!(vcx.debug_bounds("drawer-deliv-undo-0").is_none());
    assert!(vcx.debug_bounds("drawer-art-undo-0").is_none());

    // 6. Returning A (in-flight) -> B -> A: restoring `set_verify_undo_in_flight(true)`
    //    before async refresh settles must NOT be clobbered by subsequent
    //    `clear_undo_targets_if_session_changed(Some(A))` or `toggle_deliverables`.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session(&sid_a, cx);
        // Simulate FlowyApp's SessionOpened handler restoring in-flight state
        // while `verify_summary_refresh` for `sid_a` is still pending on background executor.
        panel.set_verify_undo_in_flight(true, cx);
        assert!(panel.drawer.read(cx).undo_in_flight);
        assert!(!panel.drawer.read(cx).undo_targets_loaded);
        assert_eq!(
            panel.drawer.read(cx).undo_targets_session_id.as_deref(),
            Some(sid_a.as_str())
        );

        panel.drawer.update(cx, |drawer, cx| {
            drawer.clear_undo_targets_if_session_changed(
                Some(sid_a.as_str()),
                cx,
            );
        });
        assert!(
            panel.drawer.read(cx).undo_in_flight,
            "same-session clear check while async refresh is pending must preserve undo_in_flight"
        );

        panel.toggle_deliverables(cx);
        assert!(
            panel.drawer.read(cx).undo_in_flight,
            "toggle_deliverables while async refresh is pending must preserve undo_in_flight"
        );
    });
    vcx.run_until_parked();
    panel.read_with(&vcx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.undo_in_flight,
            "completing async refresh for session A must preserve undo_in_flight"
        );
        assert!(drawer.undo_targets_loaded);
        assert_eq!(
            drawer.undo_targets_session_id.as_deref(),
            Some(sid_a.as_str())
        );
    });

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
