use super::super::*;
use super::submission_panel;
use gpui::{AppContext, TestAppContext, VisualTestContext};
use gpui_kit::test::TestQueryExt;

#[gpui::test]
fn board_lines_cache_skips_cloning_outside_timeline_tab(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-panel-board-lines-cache");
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

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.open_board(cx);
        assert_eq!(panel.board_state(cx).selected_session_id(), None);
        assert!(
            panel.diagnostics_cache.cached_trace.is_none(),
            "Global Board must not load trace cache eagerly"
        );

        panel.enter_board_session(sid.clone(), cx);
        assert_eq!(
            panel.board_state(cx).selected_session_id(),
            Some(sid.as_str())
        );
        panel.open_board_agent_trace(
            crate::board::state::ROUTER_AGENT_ID.into(),
            sid.clone(),
            "Router".into(),
            crate::ports::AgentPersonaRole::Lead,
            cx,
        );
        assert_eq!(
            panel
                .diagnostics_cache
                .cached_trace
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some(sid.as_str()),
            "opening AgentTrace modal must populate cached_trace"
        );

        panel.close_board_drawer(cx);
        assert!(
            panel.diagnostics_cache.cached_trace.is_none(),
            "closing board modal/drawer must drop cached_trace"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn board_preview_failed_gate_uses_inspected_board_session_not_chat_feed(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-panel-board-preview-gate");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let chat_failed_file = root.join("chat_failed_board_ok.md");
    let board_failed_file = root.join("board_failed.md");
    std::fs::write(&chat_failed_file, "# ok on board").expect("write md");
    std::fs::write(&board_failed_file, "# failed on board").expect("write md");
    let chat_failed_str = chat_failed_file.to_string_lossy().into_owned();
    let board_failed_str = board_failed_file.to_string_lossy().into_owned();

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
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("chat-sess".into()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::Verification {
                        report_id: "rep-chat".into(),
                        artifact_path: chat_failed_str.clone(),
                        artifact_hash: "0000".into(),
                        ok: false,
                        issues: vec![flowy_agent::VerificationIssue {
                            code: "formula_error".into(),
                            field: "file".into(),
                        }],
                        semantic_hint: None,
                        override_used: false,
                        provenance_warnings: Vec::new(),
                        source_session_id: None,
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });

        panel.surface = StudioSurface::Board;
        panel.board_snapshot.sessions =
            vec![crate::ports::SessionBoardGroup {
                session_id: "s-board".into(),
                title: "Board Session".into(),
                workspace_name: None,
                workspace_display: String::new(),
                updated_at: 1_700_000_000_000,
                pinned: false,
                archived: false,
                preview: None,
                assistant_summary: None,
                branches: vec![
                    crate::ports::WorkBranchSummary {
                        id: "b-pass".into(),
                        owner_session_id: None,
                        skill_label: crate::ports::SkillLabel::Key(
                            "board.skill_work",
                        ),
                        phase: crate::ports::BranchPhase::Delivered {
                            override_used: false,
                            hash_short: "abcd".into(),
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: "chat_failed_board_ok.md".into(),
                        deliverable_path: Some(chat_failed_str.clone()),
                        format: crate::ports::DeliverableFormat::Markdown,
                        is_workspace_change: false,
                        progress_pct: 100.0,
                        detail: String::new(),
                        work_progress: None,
                    },
                    crate::ports::WorkBranchSummary {
                        id: "b-fail".into(),
                        owner_session_id: None,
                        skill_label: crate::ports::SkillLabel::Key(
                            "board.skill_work",
                        ),
                        phase: crate::ports::BranchPhase::NeedsApproval {
                            report_id: "rep-board".into(),
                            artifact_path: board_failed_str.clone(),
                            summary: "failed".into(),
                            issues: Vec::new(),
                            semantic_hint: None,
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: "board_failed.md".into(),
                        deliverable_path: Some(board_failed_str.clone()),
                        format: crate::ports::DeliverableFormat::Markdown,
                        is_workspace_change: false,
                        progress_pct: 50.0,
                        detail: String::new(),
                        work_progress: None,
                    },
                ],
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count: 2,
                total_file_count: 2,
                session_contract: None,
                has_blocker: true,
                has_delivered: true,
                is_running: false,
                is_active: true,
                group_kpi: crate::ports::BoardKpiSummary::default(),
                ..crate::ports::SessionBoardGroup::default()
            }];
        panel.update_board_state(cx, |s| { s.enter_session("s-board".into()); });

        panel.set_preview_file(Some(chat_failed_str.clone()), cx);
        assert_eq!(
            panel.drawer.read(cx).preview_state.file.as_deref(),
            Some(chat_failed_str.as_str()),
            "unrelated chat failure must not block previewing passed board deliverable"
        );

        panel.set_preview_file(Some(board_failed_str), cx);
        assert!(
            panel.drawer.read(cx).preview_state.file.is_none(),
            "NeedsApproval deliverable on inspected board session must be blocked"
        );
        assert_eq!(panel.notice, Some("verify.card.failed"));
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_file_from_board_opens_inspected_session_and_attaches_quote(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-panel-board-quote");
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

    panel.update(cx, |panel, cx| {
        let sid_a = panel.agent.create_session().expect("session A");
        let sid_b = panel.agent.create_session().expect("session B");
        panel.open_session(&sid_b, cx);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(sid_b.as_str())
        );

        panel.open_board(cx);
        panel.update_board_state(cx, |s| { s.enter_session(sid_a.clone()); });
        panel.open_board_agent_trace(
            crate::board::state::ROUTER_AGENT_ID.into(),
            sid_a.clone(),
            "Lead".into(),
            crate::ports::AgentPersonaRole::Lead,
            cx,
        );
        assert!(panel.board_state(cx).active_modal.is_some());
        panel.drawer.update(cx, |drawer, _| {
            drawer.preview_state.file = Some("/tmp/q.md".into());
        });

        panel.quote_file_to_composer("/tmp/q.md", None, cx);
        assert_ne!(panel.surface, StudioSurface::Board);
        assert!(panel.board_state(cx).active_modal.is_none());
        assert!(panel.drawer.read(cx).preview_state.file.is_none());
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(sid_a.as_str()),
            "quoting from Board must switch active session to inspected session A"
        );
        assert!(
            panel
                .active_quote
                .as_ref()
                .is_some_and(|q| q.excerpt.contains("q.md")),
            "attached file quote must survive transition from Board"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn batch2_migrated_scroll_areas_render_across_surfaces_and_popovers(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-batch2-scroll");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    // 1. Home stage (`studio-scroll`)
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let home_bounds = vcx
        .debug_bounds("studio-scroll")
        .expect("studio-scroll bounds on Home");
    assert!(
        home_bounds.size.height >= gpui::px(200.)
            && home_bounds.size.width >= gpui::px(300.),
        "Home studio-scroll collapsed: {:?}",
        home_bounds.size
    );

    // 2. Popovers (`composer-add-menu-scroll`, `model-menu-scroll`, `bg-tasks-scroll`)
    // Open a Chat Router session so bottom composer anchors have full headroom.
    let sid = panel.update(vcx, |panel, cx| {
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel.set_tiers(
            [Model::Max, Model::Standard, Model::Lite]
                .into_iter()
                .map(|tier| crate::TierView {
                    tier,
                    pro_badge: tier != Model::Lite,
                    selected: tier == Model::Lite,
                    ..crate::TierView::blank()
                })
                .collect(),
            cx,
        );
        panel.set_installed_skills(
            (0..6)
                .map(|i| crate::ports::SkillChip {
                    id: format!("skill-{i}"),
                    title: format!("Skill {i}"),
                    summary: "Long enough skill summary for menu overflow"
                        .into(),
                    argument_hint: None,
                    official: true,
                })
                .collect(),
            cx,
        );
        let sid = panel.agent.create_router_session().expect("router session");
        panel.open_session(&sid, cx);
        sid
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::AddMenu);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-add-menu-root").is_some(),
        "AddMenu must open on fixed Root page"
    );
    assert!(
        vcx.debug_bounds("composer-add-menu-scroll").is_none(),
        "AddMenu Root must remain scrollbar-free"
    );
    panel.update(vcx, |panel, cx| {
        panel.add_menu_page = crate::panel::AddMenuPage::Skills;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let add_bounds = vcx
        .debug_bounds("composer-add-menu-scroll")
        .expect("composer-add-menu-scroll bounds on Skills sub-page");
    assert!(
        add_bounds.size.height >= gpui::px(160.)
            && add_bounds.size.height <= gpui::px(380.)
            && add_bounds.size.width >= gpui::px(240.)
            && add_bounds.size.width <= gpui::px(260.),
        "composer-add-menu-scroll bounds invalid: {:?}",
        add_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::ModelMenu);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let model_bounds = vcx
        .debug_bounds("model-menu-scroll")
        .expect("model-menu-scroll bounds");
    assert!(
        model_bounds.size.height >= gpui::px(120.)
            && model_bounds.size.height <= gpui::px(420.)
            && model_bounds.size.width >= gpui::px(360.),
        "model-menu-scroll bounds invalid: {:?}",
        model_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel.close_all_popovers();
        panel.popover_works.current_works = (0..6)
            .map(|i| flowy_agent::ChildWorkSummary {
                work_id: format!("w-{i}"),
                root_session_id: sid.clone(),
                title: format!("Background task {i}"),
                access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                origin: flowy_agent::SessionOrigin::Home,
                workspace_root: None,
                state: flowy_agent::ChildWorkState::Running,
                turn_status: flowy_agent::TurnStatus::Running,
                contract_revision: None,
                heartbeat: None,
                pending_cards: Vec::new(),
                delivered_artifact_ids: Vec::new(),
                missing_items: Vec::new(),
                objects: Vec::new(),
                verified_passed: false,
                last_stop_handoff: None,
                updated_at: 1_760_000_000_000 + i,
            })
            .collect();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::BgTasks);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bg_bounds = vcx
        .debug_bounds("bg-tasks-scroll")
        .expect("bg-tasks-scroll bounds");
    assert!(
        bg_bounds.size.height >= gpui::px(200.)
            && bg_bounds.size.height <= gpui::px(380.)
            && bg_bounds.size.width >= gpui::px(340.),
        "bg-tasks-scroll bounds invalid: {:?}",
        bg_bounds.size
    );

    // 3. Open right drawer (`drawer-source-scroll` + drawer `render_table_preview`)
    let csv_path = root.join("wide_table.csv");
    std::fs::write(
        &csv_path,
        "column_one,column_two,column_three,column_four,column_five\nval1,val2,val3,val4,val5\nval6,val7,val8,val9,val10\n",
    )
    .expect("write csv preview fixture");
    let rs_path = root.join("wide_source.rs");
    std::fs::write(
        &rs_path,
        format!(
            "fn wide_function() {{ let long_line = \"{}\"; }}\n",
            "x".repeat(240)
        ),
    )
    .expect("write code preview fixture");

    panel.update(vcx, |panel, cx| {
        panel.close_all_popovers();
        panel.popover_works.current_works.clear();
        panel.drawer.update(cx, |drawer, _| {
            drawer.drawer_open = true;
        });
        panel.set_preview_file(
            Some(csv_path.to_string_lossy().into_owned()),
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let drawer_table_bounds = vcx
        .debug_bounds("preview-table-scroll")
        .expect("drawer preview-table-scroll bounds");
    assert!(
        drawer_table_bounds.size.height >= gpui::px(40.)
            && drawer_table_bounds.size.width >= gpui::px(120.),
        "drawer preview-table-scroll collapsed: {:?}",
        drawer_table_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel
            .set_preview_file(Some(rs_path.to_string_lossy().into_owned()), cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let source_bounds = vcx
        .debug_bounds("drawer-source-scroll")
        .expect("drawer-source-scroll bounds");
    assert!(
        source_bounds.size.height >= gpui::px(24.)
            && source_bounds.size.width >= gpui::px(120.),
        "drawer-source-scroll collapsed: {:?}",
        source_bounds.size
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage5_default_ui_copy_has_no_internal_roles_or_raw_keys_in_zh_and_en(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "stage5-copy-hygiene");
    panel.update(cx, |panel, _| {
        for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(locale);
            assert!(
                !i18n
                    .tf("board.section_delegated_workers", &[("count", "2")])
                    .to_ascii_lowercase()
                    .contains("worker"),
                "[{locale:?}] board.section_delegated_workers leaked worker",
            );
            assert!(
                !i18n
                    .tf("card.from_work", &[("title", "Task A")])
                    .to_ascii_lowercase()
                    .contains("work:"),
                "[{locale:?}] card.from_work leaked internal work wording",
            );
            let bg_fallback = i18n.t("chat.bg_task_fallback");
            assert!(
                !bg_fallback.starts_with("chat.") && !bg_fallback.is_empty(),
                "[{locale:?}] missing localized chat.bg_task_fallback: {bg_fallback}",
            );
        }
        let localized =
            crate::drawer::WorkbenchDrawer::localize_step_text_with(
                "chat.status_error",
                &|k| panel.t(k),
            );
        assert!(!localized.starts_with("chat."));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn round2_t06_studio_board_drawer_and_chat_project_same_host_state() {
    use flowy_agent::{
        ChildWorkState, ChildWorkSummary, SessionSummary, TurnStatus,
        WorkAccessMode,
    };
    use std::collections::BTreeSet;

    let parent = SessionSummary {
        id: "r-t06".into(),
        title: "Round2 T06 Router".into(),
        updated_at: 1_760_000_000_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let make_work = |id: &str,
                     state: ChildWorkState,
                     rev: u32,
                     deliv: Vec<String>,
                     verified: bool,
                     turn: TurnStatus| ChildWorkSummary {
        work_id: id.into(),
        root_session_id: parent.id.clone(),
        title: format!("Work {id}"),
        state,
        access_mode: WorkAccessMode::ReadWrite,
        origin: flowy_agent::SessionOrigin::Home,
        workspace_root: None,
        turn_status: turn,
        updated_at: 1_760_000_001_000,
        contract_revision: Some(rev),
        delivered_artifact_ids: deliv,
        verified_passed: verified,
        missing_items: Vec::new(),
        objects: Vec::new(),
        last_stop_handoff: None,
        heartbeat: None,
        pending_cards: Vec::new(),
    };
    let w_v2_failed = make_work(
        "w-v2-failed",
        ChildWorkState::Failed,
        2,
        Vec::new(),
        false,
        TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );
    let w_v3_delivered = make_work(
        "w-v3-deliv",
        ChildWorkState::Delivered,
        3,
        vec!["art-v3".into()],
        false,
        TurnStatus::Completed,
    );
    let w_v4_verified = make_work(
        "w-v4-ver",
        ChildWorkState::Delivered,
        4,
        vec!["art-v4".into()],
        true,
        TurnStatus::Completed,
    );

    // Drawer badge keys align strictly with verified_passed vs delivered vs failed.
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v2_failed),
        "chat.status_error"
    );
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v3_delivered),
        "chat.status_delivered"
    );
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v4_verified),
        "verify.card.passed"
    );

    let works = [w_v2_failed, w_v3_delivered, w_v4_verified];
    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let localize = |key: &str| i18n.t(key);
        let (_branches, delegations) = crate::ports::project_router_children(
            &parent,
            &works,
            &BTreeSet::new(),
            &localize,
            |_| Vec::new(),
            |_| Vec::new(),
            |_| None,
        );
        assert_eq!(delegations.len(), 3);
        let d_failed = delegations
            .iter()
            .find(|d| d.session_id == "w-v2-failed")
            .unwrap();
        let d_deliv = delegations
            .iter()
            .find(|d| d.session_id == "w-v3-deliv")
            .unwrap();
        let d_ver = delegations
            .iter()
            .find(|d| d.session_id == "w-v4-ver")
            .unwrap();
        assert_eq!(d_failed.status_hint, i18n.t("chat.status_error"));
        assert_eq!(d_deliv.status_hint, i18n.t("chat.status_delivered"));
        assert_eq!(d_ver.status_hint, i18n.t("verify.card.passed"));
        assert_ne!(d_deliv.status_hint, d_ver.status_hint);
    }
}

#[gpui::test]
fn s2_t4a_board_global_and_speech_localize_keys_in_zh_and_en(
    cx: &TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-s2-t4a-board-key");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-board-leak",
            "sessions": [
                {
                    "id": "r-board-leak",
                    "title": "科技新闻简报",
                    "titled": true,
                    "updated_at": 600,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "查一下今天科技新闻并全文贴出来"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "a-1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "chat.no_full_text_available"}],
                            "source": {"kind": "model", "provider": "mock", "model": "lite"}
                        }
                    ]
                }
            ]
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
            gpui::size(gpui::px(1200.), gpui::px(1600.)),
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
            .expect("open window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel");
    let handle = window_slot.expect("window");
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
        panel.open_session("r-board-leak", cx);
        panel.set_surface(StudioSurface::Board, cx);
        panel.update_board_state(cx, |s| s.board_width_px = 1200.0);
        panel.refresh_board_snapshot(cx);
        let group = panel
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-board-leak")
            .expect("r-board-leak must load into board_snapshot");
        assert_eq!(
            group.assistant_summary.as_deref(),
            Some("chat.no_full_text_available")
        );
        panel.enter_board_session("r-board-leak".to_owned(), cx);
        assert_eq!(
            panel
                .active_board_session_group(cx)
                .map(|g| g.session_id.as_str()),
            Some("r-board-leak")
        );
        cx.notify();
    });
    draw(&mut vcx);

    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut expected_i18n = I18n::embedded("Flowy");
        expected_i18n.set_locale(locale);
        let expected_summary = expected_i18n.t("chat.no_full_text_available");
        assert!(
            !expected_summary.is_empty() && !expected_summary.contains("chat."),
            "expected localized text for {locale:?}, got {expected_summary}"
        );

        // 1. Global overview task row subline must localize without raw key leak.
        panel.update(&mut vcx, |panel, cx| {
            let mut next = I18n::embedded("Flowy");
            next.set_locale(locale);
            panel.sync_i18n(next, cx);
            panel.update_board_state(cx, |s| s.board_width_px = 1200.0);
            panel.enter_board_global(cx);
            panel.refresh_board_snapshot(cx);
            cx.notify();
        });
        draw(&mut vcx);

        let global_leaked: Vec<_> = vcx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|el| {
                    el.label().is_some_and(|l| {
                        l.contains("chat.no_full_text_available")
                            || l.contains("board.")
                    })
                })
                .collect()
        });
        assert!(
            global_leaked.is_empty(),
            "raw i18n key must never render on Global Board ({locale:?}): {global_leaked:?}"
        );
        let global_localized_hits: Vec<_> = vcx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::Status)
                .into_iter()
                .filter(|el| {
                    el.visible()
                        && el
                            .label()
                            .is_some_and(|l| l.contains(&expected_summary))
                })
                .collect()
        });
        assert!(
            !global_localized_hits.is_empty(),
            "Global Board task subline must expose localized summary Status label ({locale:?})"
        );

        // 2. Single-Session topology router speech must sanitize live_excerpt without raw key leak.
        panel.update(&mut vcx, |panel, cx| {
            panel.enter_board_session("r-board-leak".to_owned(), cx);
            panel.refresh_board_snapshot(cx);
            cx.notify();
        });
        draw(&mut vcx);

        assert!(
            vcx.debug_bounds("board-router-speech").is_some(),
            "board-router-speech selector must be mounted ({locale:?})"
        );
        let leaked: Vec<_> = vcx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|el| {
                    el.label().is_some_and(|l| {
                        l.contains("chat.no_full_text_available")
                            || l.contains("board.")
                    })
                })
                .collect()
        });
        assert!(
            leaked.is_empty(),
            "raw i18n key must never render on Single-Session Board ({locale:?}): {leaked:?}"
        );
        let hits: Vec<_> = vcx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::Status)
                .into_iter()
                .filter(|el| {
                    el.visible()
                        && el
                            .label()
                            .is_some_and(|l| l.contains(&expected_summary))
                })
                .collect()
        });
        assert!(
            !hits.is_empty(),
            "localized board-router-speech must render and expose Status aria_label ({locale:?})"
        );

        let sanitized_trunc = crate::sanitize_user_facing_summary(
            "chat.full_text_truncated_open_file:brief.md",
            &|k| expected_i18n.t(k),
        );
        assert!(
            sanitized_trunc.contains("brief.md")
                && !sanitized_trunc.contains("chat.full_text_truncated"),
            "truncated file hint must localize cleanly ({locale:?}): {sanitized_trunc}"
        );
        assert_eq!(
            crate::sanitize_user_facing_summary(
                "chat.no_full_text_available",
                &|k| expected_i18n.t(k),
            ),
            expected_summary
        );
    }

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn credits_view_state_labels_are_distinct_from_real_zero_in_all_locales() {
    use crate::CreditsViewState;
    use flowy_i18n::{I18n, Locale};

    for locale in Locale::ALL {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let states = [
            CreditsViewState::Unavailable,
            CreditsViewState::Error,
            CreditsViewState::Loading,
            CreditsViewState::Ready {
                total: 0,
                free: Some(0),
                daily: None,
            },
        ];
        let labels: Vec<_> = states
            .iter()
            .map(|state| state.format_label(|k| i18n.t(k)))
            .collect();
        assert_eq!(labels[3], "0");
        for (i, label) in labels.iter().enumerate() {
            assert!(!label.starts_with("credits."), "{locale:?}: {label}");
            for (j, other) in labels.iter().enumerate() {
                if i != j {
                    assert_ne!(
                        label, other,
                        "duplicate credits label in {locale:?}"
                    );
                }
            }
        }
    }
}

#[gpui::test]
fn tc14_permission_confirmation_and_downgrade_in_both_themes(
    cx: &mut TestAppContext,
) {
    use flowy_agent::PermissionMode;
    for mode in [flowy_ui::ThemeMode::Light, flowy_ui::ThemeMode::Dark] {
        let root = crate::test_support::temp_test_path("flowy-permission-mode");
        let (panel, view) = cx.add_window_view(|window, cx| {
            let ui = UiContext::new(
                flowy_ui::ThemeOptions {
                    mode,
                    ..Default::default()
                },
                false,
                cx,
            );
            StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
                ui,
                window,
                cx,
            )
        });
        let sid = panel.update(view, |panel, cx| {
            let sid = panel.agent.create_home_session().unwrap();
            panel.request_permission_mode(PermissionMode::FullAccess, cx);
            assert!(matches!(panel.popover, ActivePopover::FullAccessConfirm));
            assert_eq!(
                panel.agent.session_effective_permission_mode(&sid),
                PermissionMode::Auto
            );
            sid
        });
        view.run_until_parked();
        panel.update(view, |panel, cx| {
            panel.confirm_full_access(cx);
            assert_eq!(
                panel.agent.session_effective_permission_mode(&sid),
                PermissionMode::FullAccess
            );
            panel.request_permission_mode(PermissionMode::Auto, cx);
            assert_eq!(
                panel.agent.session_effective_permission_mode(&sid),
                PermissionMode::Auto
            );
        });
        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
