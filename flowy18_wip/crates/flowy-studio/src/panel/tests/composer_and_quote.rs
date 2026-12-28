use super::super::*;
use super::{open_panel, submission_panel, visible_prompt};
use gpui::{AppContext, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

#[gpui::test]
fn persisted_error_is_visible_on_the_first_frame(cx: &TestAppContext) {
    let root = crate::test_support::temp_test_path("flowy-studio-working");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    // The agent boots from its structured index, the panel projection from
    // the UI index; both must agree that the active session ended in error.
    std::fs::write(
        sessions.join("history.json"),
        r#"{"active":"s1","sessions":[{"id":"s1","status":{"kind":"error","message":"chat.status_error"}}]}"#,
    )
    .unwrap();
    std::fs::write(
        sessions.join("index.json"),
        r#"{"active":"s1","sessions":[{"id":"s1","title":"t","updated_at":1,"titled":true,"lines":[],"status":{"kind":"error","message":"chat.status_error"}}]}"#,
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
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel.status,
            flowy_agent::TurnStatus::Error {
                message: "chat.status_error".into(),
            }
        );
        let working = panel.working.read(cx);
        assert!(working.is_visible());
        assert!(working.is_error());
        let expected = panel.i18n.t("chat.status_error");
        assert_ne!(expected, "chat.status_error");
        assert_eq!(working.label(), expected);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn chat_surface_enter_submits_through_the_chat_composer(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-chat-enter");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.update(|window, cx| {
        // The composer's editor advertises the `Input` key context, the
        // same one the app binds its submit chord against.
        cx.bind_keys([gpui::KeyBinding::new(
            "enter",
            crate::SubmitComposer,
            Some("Input"),
        )]);
        panel.update(cx, |panel, cx| {
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "mock-model".into(),
                name: "Mock model".into(),
                ..Default::default()
            }]);
            panel.cloud_ready = true;
            super::open_opus(panel, cx);
            panel.set_surface(StudioSurface::Chat, cx);
            panel.fill_prompt("hello", cx);
        });
        use gpui::Focusable;
        let handle = panel.read(cx).prompt.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        // Submitting queues the cleared draft for the next render.
        assert_eq!(visible_prompt(panel, cx), "");
        assert!(panel.agent.has_messages());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn legacy_home_keeps_shift_enter_newline_and_cannot_submit_on_enter(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-enter");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.update(|window, cx| {
        // The app installs these in `flowy_app::app::run`; a studio-only
        // test has to install the same bindings to exercise the handler.
        cx.bind_keys([
            gpui::KeyBinding::new(
                "enter",
                crate::SubmitComposer,
                Some("Input"),
            ),
            gpui::KeyBinding::new(
                "shift-enter",
                gpui_kit::base::input::Enter {
                    secondary: false,
                    shift: true,
                },
                Some("Input"),
            ),
        ]);
        panel.update(cx, |panel, cx| {
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "mock-model".into(),
                name: "Mock model".into(),
                ..Default::default()
            }]);
            panel.cloud_ready = true;
            panel.fill_prompt("hello", cx);
        });
        use gpui::Focusable;
        let handle = panel.read(cx).prompt.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    // The old Home surface preserves text without dispatching a PA turn.
    cx.simulate_keystrokes("shift-enter");
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "hello\n");
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "hello\n");
        assert_eq!(panel.notice, Some("chat.legacy_session_handoff_hint"));
        assert!(panel.agent.list_sessions().is_empty());
        assert_eq!(panel.agent.pending_acceptances().len(), 0);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn theme_changes_preserve_draft_and_do_not_leak_between_panels(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-theme");
    let (first_ui, second_ui, theme) = cx.update(|cx| {
        let first_ui =
            UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let second_ui =
            UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let theme = first_ui.theme.clone();
        (first_ui, second_ui, theme)
    });
    let panel_config =
        |root: &PathBuf| crate::test_support::test_studio_config(root.clone());
    let first = open_panel(cx, {
        let config = panel_config(&root);
        move |window, cx| StudioPanel::new(config, first_ui, window, cx)
    });
    let second = open_panel(cx, {
        let config = panel_config(&root);
        move |window, cx| StudioPanel::new(config, second_ui, window, cx)
    });
    cx.update(|cx| {
        first.update(cx, |panel, cx| {
            panel.fill_prompt("preserve draft", cx);
        });
    });
    cx.update(|cx| {
        theme.update(cx, |theme, cx| {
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
    cx.update(|cx| {
        assert!(first.read(cx).theme.dark);
        assert!(!second.read(cx).theme.dark);
        assert_eq!(first.read(cx).prompt.read(cx).value(), "preserve draft");
    });
    drop(first);
    drop(second);
    drop(theme);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn active_popover_enforces_mutual_exclusion_and_overlay_dismissal(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "popover-seam");
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.active_popup_scope(), None);

        panel.toggle_popover(ActivePopover::EnvStatus);
        assert_eq!(panel.active_popup_scope(), Some("env-status-popover"));

        // Opening the unified `+` menu automatically replaces EnvStatus.
        panel.toggle_popover(ActivePopover::AddMenu);
        assert_eq!(panel.active_popup_scope(), Some("composer-add-menu"));
        assert!(panel.is_add_menu_open());

        // Opening the composer model menu replaces AddMenu (never two popovers).
        panel.toggle_popover(ActivePopover::ModelMenu);
        assert_eq!(panel.active_popup_scope(), Some("model-list"));
        assert!(panel.is_model_menu_open());
        assert!(!panel.is_add_menu_open());

        // Same popover toggles closed.
        panel.toggle_popover(ActivePopover::ModelMenu);
        assert_eq!(panel.active_popup_scope(), None);

        // Overlay dismissal only closes matching scope and also handles Flow Modal.
        panel.toggle_popover(ActivePopover::BgTasks);
        assert!(!panel.dismiss_overlay("model-list", cx));
        assert_eq!(panel.active_popup_scope(), Some("bg-tasks-popover"));
        assert!(panel.dismiss_overlay("bg-tasks-popover", cx));
        assert_eq!(panel.active_popup_scope(), None);

        // Opening a missing session falls back cleanly to Global scope without ghost drawer.
        panel.enter_board_session("s-missing".into(), cx);
        assert_eq!(panel.board_state(cx).selected_session_id(), None);
        assert!(!panel.has_board_drawer());

        // A resolvable session enters single-session scope cleanly and scope menu dismisses via overlay scope.
        panel.surface = StudioSurface::Board;
        panel.update_board_state(cx, |s| s.board_width_px = 680.0);
        panel
            .board_snapshot
            .sessions
            .push(crate::ports::SessionBoardGroup {
                session_id: "s-demo".into(),
                title: "Demo".into(),
                workspace_name: None,
                workspace_display: String::new(),
                updated_at: 0,
                pinned: false,
                archived: false,
                preview: None,
                assistant_summary: None,
                branches: vec![crate::ports::WorkBranchSummary {
                    id: "b-demo".into(),
                    owner_session_id: None,
                    skill_label: crate::ports::SkillLabel::Key(
                        "board.skill_work",
                    ),
                    phase: crate::ports::BranchPhase::Idle,
                    deliverable_name: "Demo".into(),
                    deliverable_path: None,
                    format: crate::ports::DeliverableFormat::Other,
                    is_workspace_change: false,
                    progress_pct: 100.0,
                    detail: String::new(),
                    work_progress: None,
                }],
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count: 1,
                total_file_count: 0,
                session_contract: None,
                has_blocker: false,
                has_delivered: false,
                is_running: false,
                is_active: false,
                group_kpi: crate::ports::BoardKpiSummary::default(),
                ..crate::ports::SessionBoardGroup::default()
            });
        panel.enter_board_session("s-demo".into(), cx);
        assert_eq!(panel.board_state(cx).selected_session_id(), Some("s-demo"));
        assert!(!panel.has_board_drawer());
        panel.toggle_popover(ActivePopover::BoardScope);
        assert_eq!(panel.active_popup_scope(), Some("board-scope-menu"));
        assert!(panel.dismiss_overlay("board-scope-menu", cx));
        assert_eq!(panel.active_popup_scope(), None);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_banner_overwrites_clears_isolates_sessions_and_roundtrips_skill_prompt(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-quote");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut panel = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel
    });
    let sid_a = Rc::new(RefCell::new(String::new()));
    let sid_b = Rc::new(RefCell::new(String::new()));
    panel.update(cx, |panel, cx| {
        let a = panel
            .agent
            .create_router_session()
            .expect("create router session A");
        let b = panel
            .agent
            .create_router_session()
            .expect("create router session B");
        *sid_a.borrow_mut() = a.clone();
        *sid_b.borrow_mut() = b;
        panel.open_session(&a, cx);

        // Second quote replaces first quote cleanly (single-quote WeChat semantics).
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "第一条长引用：先查环境诊断",
            cx,
        );
        panel.set_active_quote(
            crate::quote::QuoteRole::User,
            &"第二条超长中文引用摘要：".repeat(16),
            cx,
        );
        let quote = panel.active_quote.as_ref().expect("latest quote kept");
        assert_eq!(quote.role, crate::quote::QuoteRole::User);
        assert!(quote.excerpt.chars().count() <= 160);
        assert!(quote.excerpt.ends_with('\u{2026}'));
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("composer-quote-banner").is_some());

    // Clicking X clears the quote banner immediately.
    let clear_btn = cx
        .debug_bounds("composer-quote-clear")
        .expect("quote clear X button rendered");
    cx.simulate_click(clear_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.active_quote.is_none());
    });
    assert!(cx.debug_bounds("composer-quote-banner").is_none());

    // Switching sessions isolates quotes per conversation.
    panel.update(cx, |panel, cx| {
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "会话 A 的关键结论",
            cx,
        );
        panel.open_session(&sid_b.borrow(), cx);
        assert!(
            panel.active_quote.is_none(),
            "session B must not inherit session A quote"
        );
        panel.open_session(&sid_a.borrow(), cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的关键结论")
        );
    });

    // Cold-start deferred send with mounted inline `/skill:` preserves Skill & quote cleanly.
    panel.update(cx, |panel, cx| {
        let skill = crate::ports::SkillChip {
            id: "flowy/xlsx-summary".into(),
            title: "表格总结".into(),
            summary: String::new(),
            argument_hint: None,
            official: true,
        };
        let prefill = panel.composer.update(cx, |composer, _| {
            composer.prepare_skill_prefill_content(&skill, "整理本季度销售报表")
        });
        panel.set_prompt_content(prefill, cx);
        let compiled = panel.composer.read(cx).compile_submission(
            panel.pending_prompt_content().as_ref(),
            panel.active_quote.as_ref(),
            cx,
        );
        assert_eq!(compiled.skills.len(), 1);
        assert_eq!(compiled.skills[0].skill_id, "flowy/xlsx-summary");
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.agent.bind_opus_for_test(&sid_a.borrow()).unwrap();
        panel.send_prompt(cx);
        assert!(
            panel.active_quote.is_none(),
            "quote clears once deferred prompt is accepted"
        );
        let pending = panel.agent.pending_acceptances();
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0].text.starts_with(
                "> \u{275d} Flowy: 会话 A 的关键结论\n\n整理本季度销售报表"
            ),
            "packed deferred text was: {}",
            pending[0].text
        );

        // Render a User bubble containing that packed text and confirm top quote preview appears.
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid_a.borrow().clone()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::User {
                        text: pending[0].text.clone(),
                        message_id: None,
                        submission: None,
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.surface = StudioSurface::Chat;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("chat-user-quote-preview").is_some(),
        "quoted User bubble renders top excerpt strip"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_session_sync_covers_home_project_and_artifact_transitions(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy_studio_quote_sync_test");
    let proj_dir = root.join("proj");
    std::fs::create_dir_all(&proj_dir).expect("create project folder");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let sid_a = Rc::new(RefCell::new(String::new()));
    let sid_b = Rc::new(RefCell::new(String::new()));
    panel.update(cx, |panel, cx| {
        let a = panel
            .agent
            .create_router_session()
            .expect("create session A");
        let b = panel
            .agent
            .create_router_session()
            .expect("create session B");
        *sid_a.borrow_mut() = a.clone();
        *sid_b.borrow_mut() = b.clone();
        panel.open_session(&a, cx);
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "会话 A 的待保留引用",
            cx,
        );

        // External session clear followed by show_new_home stashes A's quote cleanly.
        let _ = panel.agent.clear_active();
        panel.show_new_home(cx);
        assert!(
            panel.active_quote.is_none(),
            "home view clears active quote banner"
        );
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "reopening A restores stashed quote after show_new_home"
        );

        // Host selecting B then calling show_selected_artifact syncs active_quote via refresh_chat.
        panel.agent.select_session(&b).expect("host select B");
        let _ = panel.show_selected_artifact("missing-artifact", cx);
        assert!(
            panel.active_quote.is_none(),
            "show_selected_artifact drops A's quote when agent active session is B"
        );
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "returning to A after show_selected_artifact still preserves A's quote"
        );

        // Rolled-back open_artifact_source keeps A's quote intact.
        assert!(panel
            .open_artifact_source(&b, "missing-artifact", cx)
            .is_err());
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "failed open_artifact_source rollback restores A's quote"
        );

        // Binding a draft workspace from an active session stashes A's quote cleanly.
        panel
            .bind_draft_workspace(&proj_dir, cx)
            .expect("bind draft workspace");
        assert!(panel.active_quote.is_none());
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "bind_draft_workspace must preserve session A draft quote"
        );

        // clear_thread discards the active session's quote permanently.
        panel.clear_thread(cx);
        assert!(panel.active_quote.is_none());
        panel.open_session(&a, cx);
        assert!(
            panel.active_quote.is_none(),
            "clear_thread permanently removes session A quote"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn unfocused_prompt_accepts_replace_all_and_submits_via_send_button(
    cx: &mut TestAppContext,
) {
    use gpui::Focusable as _;

    let root = crate::test_support::temp_test_path("flowy-studio-uia-prompt");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut panel = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Locale refresh updates prompt accessibility metadata without requiring focus,
    // and programmatic replacement (matching UIA SetValue -> replace_all) enables
    // chat-send and submits the text cleanly without OS focus on the textarea.
    let prompt_entity = cx.read_entity(&panel, |panel, _| panel.prompt.clone());
    panel.update(cx, |panel, cx| {
        super::open_opus(panel, cx);
        let mut en = I18n::embedded("Flowy");
        en.set_locale(flowy_i18n::Locale::En);
        panel.sync_i18n(en, cx);
    });
    let empty_send_btn = cx
        .debug_bounds("chat-send")
        .expect("disabled chat-send button rendered on empty draft");
    cx.simulate_click(empty_send_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert!(
            panel.agent.chat_history().rows.is_empty(),
            "disabled chat-send must not submit when draft is empty"
        );
    });

    cx.update(|window, cx| {
        prompt_entity.update(cx, |state, cx| {
            assert!(!state.focus_handle(cx).is_focused(window));
            state.replace_all("自动化消息 A\n第二行".to_owned(), window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "自动化消息 A\n第二行");
    });

    let send_btn = cx
        .debug_bounds("chat-send")
        .expect("chat-send button rendered after draft change");
    cx.simulate_click(send_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "");
        assert!(
            panel.agent.chat_history().rows.iter().any(|row| {
                matches!(
                    row,
                    flowy_agent::ChatLine::User { text, .. }
                        if text == "自动化消息 A\n第二行"
                )
            }),
            "expected unfocused SetValue text to submit into chat history"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn composer_context_ring_hidden_on_home_and_opens_diagnostics_context_in_chat(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "composer-context-ring");
    let mut vcx = VisualTestContext::from_window(cx.windows()[0], cx);

    // Keep the real turn open until the telemetry-only assertions finish.
    // GPUI parking alone cannot stop a Tokio completion between frames.
    let server = super::long_chat_window::MockH1Server::start();
    panel.update(&mut vcx, |panel, _| {
        panel
            .agent
            .apply_config_with_route(server.llm(), Some(server.route()))
            .unwrap();
    });

    // Home surface must never render the composer context ring.
    vcx.refresh().expect("render home");
    assert!(
        vcx.debug_bounds("composer-context-ring").is_none(),
        "Home surface must hide composer context ring"
    );

    // Empty Chat session (0 messages) must still keep the ring hidden.
    panel.update(&mut vcx, |panel, cx| {
        let empty_sid = panel
            .agent
            .create_router_session()
            .expect("create router session");
        panel.agent.bind_opus_for_test(&empty_sid).unwrap();
        panel.open_session(&empty_sid, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.refresh_board_snapshot(cx);
        assert!(!panel.agent.has_messages());
    });
    vcx.refresh().expect("render empty chat");
    assert!(
        vcx.debug_bounds("composer-context-ring").is_none(),
        "empty Chat session must hide composer context ring"
    );

    // Submitting a real message transitions to active Chat with messages and
    // populates the cached Router context report -> ring renders & opens Diagnostics -> Context.
    panel.update(&mut vcx, |panel, cx| {
        panel.cloud_ready = true;
        panel.close_drawer(cx);
        panel.fill_prompt("BG_HOLD_TASK summarize quarterly metrics", cx);
        panel.send_prompt(cx);
    });
    vcx.run_until_parked();
    server.wait_bg_started();
    panel.update(&mut vcx, |panel, cx| {
        panel.refresh_chat(cx);
        panel.refresh_board_snapshot(cx);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(panel.agent.has_messages());
        assert!(!panel.drawer.read(cx).drawer_open);
        assert!(
            panel
                .diagnostics_cache
                .cached_active_context_reports
                .is_some()
        );
    });
    vcx.refresh().expect("render active chat with ring");
    // Second frame ensures ComposerView repaints after StudioPanel pushes sync_state.
    vcx.refresh().expect("render composer synced context ring");

    let ring_bounds = vcx
        .debug_bounds("composer-context-ring")
        .expect("active Chat with messages must render composer-context-ring");
    vcx.simulate_click(ring_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    panel.update(&mut vcx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.drawer_open,
            "clicking composer context ring must open right drawer"
        );
        assert_eq!(
            *drawer.drawer_deck.active(),
            crate::drawer::DrawerTabId::Diagnostics
        );
        assert_eq!(
            drawer.diagnostics_drawer.sub_view,
            crate::ports::DiagnosticsSubView::Context
        );
        assert!(
            panel.diagnostics_cache.cached_active_context_reports.is_some(),
            "Diagnostics -> Context must keep cached_active_context_reports populated"
        );
    });

    // Closed-drawer mid-turn telemetry path: when `telemetry_revision` drifts
    // ahead of `last_context_telemetry_revision`, a non-structural Session
    // update with unchanged status must refresh `cached_active_context_reports`
    // and re-sync the composer context ring without rebuilding the full global
    // board snapshot (`board_generation` remains unchanged).
    panel.update(&mut vcx, |panel, cx| {
        panel.close_drawer(cx);
        assert!(!panel.drawer.read(cx).drawer_open);
        let active_sid = panel
            .agent
            .active_session_id()
            .expect("active session id");
        panel.diagnostics_cache.cached_active_context_reports = None;
        assert!(panel.status.is_busy(), "telemetry probe must run mid-turn");
        assert_eq!(panel.status, panel.agent.turn_status());
        let gen_before = panel.board_generation;
        panel.diagnostics_cache.last_context_telemetry_revision =
            panel.agent.telemetry_revision().wrapping_add(1);
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Session {
                id: active_sid.clone(),
            }],
            cx,
        );
        assert!(panel.status.is_busy(), "turn ended during telemetry probe");
        assert_eq!(
            panel.board_generation, gen_before,
            "telemetry-only drift must not rebuild the full global board snapshot"
        );
        assert_eq!(
            panel.diagnostics_cache.last_context_telemetry_revision,
            panel.agent.telemetry_revision()
        );
        assert!(
            panel.diagnostics_cache.cached_active_context_reports.is_some(),
            "closed-drawer telemetry refresh must repopulate cached_active_context_reports"
        );
        assert!(
            panel
                .active_router_context_report(Some(&active_sid))
                .is_some(),
            "active router context report backing composer-context-ring must be refreshed"
        );
    });
    vcx.refresh()
        .expect("re-render composer after telemetry refresh");
    vcx.refresh().expect("sync refreshed context ring");
    let ring_bounds_after = vcx
        .debug_bounds("composer-context-ring")
        .expect("composer context ring must remain mounted after closed-drawer telemetry refresh");
    vcx.simulate_click(ring_bounds_after.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.update(&mut vcx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.drawer_open,
            "re-clicking composer context ring after targeted telemetry refresh must reopen Diagnostics -> Context"
        );
        assert_eq!(
            *drawer.drawer_deck.active(),
            crate::drawer::DrawerTabId::Diagnostics
        );
        assert_eq!(
            drawer.diagnostics_drawer.sub_view,
            crate::ports::DiagnosticsSubView::Context
        );
        assert!(
            panel.diagnostics_cache.cached_active_context_reports.is_some(),
            "Diagnostics -> Context must keep refreshed context reports after reopening"
        );
    });

    server.release_bg();
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
