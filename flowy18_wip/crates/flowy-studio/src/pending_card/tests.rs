use super::handoff::localize_rollback_hint;
use super::*;
use crate::StudioPanel;
use flowy_agent::{
    BranchHeartbeat, DisambiguationOption, StopHandoffManifest, TurnStatus,
};

#[test]
fn localized_heartbeat_covers_all_observer_actions_and_redaction_edges() {
    let fake_t = |key: &str| format!("<{key}>");

    let with_secret = BranchHeartbeat {
        current_action:
            "curl -H 'Authorization: Bearer sk-1234567890abcdef1234567890'"
                .into(),
        ..BranchHeartbeat::default()
    };
    let rendered =
        format_heartbeat_line_localized(&with_secret, &fake_t).unwrap();
    assert!(!rendered.contains("sk-1234567890abcdef1234567890"));
    assert!(!rendered.to_ascii_lowercase().contains("curl"));
    assert_eq!(
        rendered,
        "<chat.progress_fetching_web> \u{00b7} <chat.status_running>"
    );
    assert_eq!(
        format_heartbeat_line_localized(&BranchHeartbeat::default(), &fake_t),
        None
    );

    let grep_hb = BranchHeartbeat {
        current_action: "grep: report.md".into(),
        ..BranchHeartbeat::default()
    };
    assert_eq!(
        format_heartbeat_line_localized(&grep_hb, &fake_t).as_deref(),
        Some(
            "<chat.progress_searching_workspace> \u{00b7} <chat.status_running>"
        )
    );

    let cases = [
        ("thinking", "<chat.thinking>"),
        ("reasoning", "<chat.thinking>"),
        ("saving_files", "<chat.status_saving_files>"),
        ("waiting_for_user", "<chat.status_waiting_for_user>"),
        ("stopping", "<chat.status_stopping>"),
    ];
    for (raw, expected) in cases {
        let hb = BranchHeartbeat {
            current_action: raw.into(),
            next_check_hint: Some("raw english hint".into()),
            awaiting_evidence: true,
            ..BranchHeartbeat::default()
        };
        assert_eq!(
            localize_heartbeat_action(&hb, &fake_t).as_deref(),
            Some(expected),
            "observer action {raw:?} should localize"
        );
        assert_eq!(
            format_heartbeat_line_localized(&hb, &fake_t).as_deref(),
            Some(expected),
            "localized line should not leak raw English next_check_hint"
        );
    }

    let evaluating = BranchHeartbeat {
        last_completed: Some("powershell (error)".into()),
        current_action: "evaluating tool evidence".into(),
        next_check_hint: Some("awaiting next model step".into()),
        ..BranchHeartbeat::default()
    };
    assert_eq!(
        localize_heartbeat_action(&evaluating, &fake_t).as_deref(),
        Some("<chat.progress_running_task> \u{00b7} <chat.status_running>")
    );
    // Should not duplicate `last_completed` when evaluating tool evidence,
    // nor expose raw `powershell`.
    assert_eq!(
        format_heartbeat_line_localized(&evaluating, &fake_t).as_deref(),
        Some("<chat.progress_running_task> \u{00b7} <chat.status_running>")
    );

    let evaluating_blank = BranchHeartbeat {
        last_completed: Some("   ".into()),
        current_action: "evaluating tool evidence".into(),
        ..BranchHeartbeat::default()
    };
    assert_eq!(
        localize_heartbeat_action(&evaluating_blank, &fake_t).as_deref(),
        Some("<chat.status_running>")
    );

    let waiting_with_last = BranchHeartbeat {
        last_completed: Some("已读取报价表".into()),
        current_action: String::new(),
        awaiting_evidence: true,
        ..BranchHeartbeat::default()
    };
    assert_eq!(
        format_heartbeat_line_localized(&waiting_with_last, &fake_t).as_deref(),
        Some("已读取报价表 \u{00b7} <card.heartbeat_waiting>")
    );
}

#[test]
fn stop_handoff_visibility_and_rollback_localization_work() {
    assert!(!stop_handoff_has_details(&StopHandoffManifest::default()));
    let verified_only = StopHandoffManifest {
        verified_effects: vec!["verify_deck (deck.pptx)".into()],
        ..StopHandoffManifest::default()
    };
    assert!(stop_handoff_has_details(&verified_only));
    assert_eq!(
        localize_rollback_hint("card.stop_rollback_none", &|k| format!(
            "<{k}>"
        )),
        "<card.stop_rollback_none>"
    );
    assert_eq!(
        localize_rollback_hint("legacy hint", &|k| format!("<{k}>")),
        "legacy hint"
    );
}

#[test]
fn disambiguation_option_subtitle_deduplicates_identical_anchor_and_preserves_distinct()
 {
    use super::disambiguation_card::disambiguation_option_subtitle;

    assert_eq!(
        disambiguation_option_subtitle("team_a/report.md", "team_a/report.md"),
        None
    );
    assert_eq!(
        disambiguation_option_subtitle(
            "Team_A/Report.md",
            "  team_a\\report.md  "
        ),
        None
    );
    assert_eq!(
        disambiguation_option_subtitle("team_a/report.md", "   "),
        None
    );
    assert_eq!(
        disambiguation_option_subtitle(
            "青禾项目报价汇报.pptx",
            "首页日期 2026-11-30"
        ),
        Some("首页日期 2026-11-30")
    );
}

#[gpui::test]
fn stopping_and_waiting_statuses_localize_and_cards_render(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-pending-card");
    std::fs::create_dir_all(&root).unwrap();
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.working_label(&TurnStatus::Stopping),
            panel.t("chat.status_stopping")
        );
        assert_eq!(
            panel.working_label(&TurnStatus::WaitingForUser),
            panel.t("chat.status_waiting_for_user")
        );
    });
    struct CardPreview {
        panel: gpui::Entity<StudioPanel>,
    }
    impl gpui::Render for CardPreview {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let (props, theme) = self.panel.read_with(cx, |panel, cx| {
                (
                    super::PendingCardsSlotProps {
                        routed_cards: Vec::new(),
                        child_titles: std::collections::HashMap::new(),
                        stale_notice: None,
                        cardless_attentions: Vec::new(),
                        selected_options: panel.pending_card_selected.clone(),
                        resolving_sessions: panel
                            .work_actions
                            .read(cx)
                            .resolving_sessions(),
                        focused_card_id: panel.pending_card_focus.clone(),
                        focus_handles: panel.pending_card_focus_handles.clone(),
                        expanded_reason_keys: panel
                            .expanded_reason_keys
                            .clone(),
                        dismissing_attentions: panel
                            .work_actions
                            .read(cx)
                            .dismissing_attentions()
                            .clone(),
                        scroll_handle: panel.pending_cards_scroll.clone(),
                        collapsed: false,
                        i18n: panel.i18n.clone(),
                    },
                    panel.theme,
                )
            });
            let noop: super::PendingCardActionHandler =
                std::sync::Arc::new(|_, _, _| {});
            let disambig =
                super::disambiguation_card::render_disambiguation_card(
                    super::disambiguation_card::DisambiguationCardInput {
                        session_id: "s-test",
                        root_session_id: "s-test",
                        source_label: None,
                        card_id: "card-disambig",
                        prompt: "把刚才那份的报价改成 32 万元",
                        impact_boundary: "我只改你选的那份，其余保持 30 万元",
                        options: &[
                            DisambiguationOption {
                                object_id: "obj-1".into(),
                                label: "青禾项目报价汇报.pptx".into(),
                                anchor_summary: "首页日期 2026-11-30".into(),
                                extension: "pptx".into(),
                            },
                            DisambiguationOption {
                                object_id: "obj-2".into(),
                                label: "青禾项目内部讨论稿.pptx".into(),
                                anchor_summary: "首页日期 2026-12-02".into(),
                                extension: "pptx".into(),
                            },
                        ],
                        allow_multi: true,
                    },
                    &props,
                    theme,
                    &noop,
                );
            let empty_disambig =
                super::disambiguation_card::render_disambiguation_card(
                    super::disambiguation_card::DisambiguationCardInput {
                        session_id: "s-test",
                        root_session_id: "s-test",
                        source_label: None,
                        card_id: "card-disambig-empty",
                        prompt: "empty options guard",
                        impact_boundary: "",
                        options: &[],
                        allow_multi: false,
                    },
                    &props,
                    theme,
                    &noop,
                );
            let multiline_preview = (0..18)
                .map(|i| format!("echo step_{i} ./dist/asset_{i}.txt"))
                .collect::<Vec<_>>()
                .join("\n");
            let approval = super::approval_card::render_tool_approval_card(
                super::approval_card::ToolApprovalCardInput {
                    session_id: "s-test",
                    root_session_id: "s-test",
                    source_label: None,
                    card_id: "card-tool",
                    tool_name: "powershell",
                    target_summary: "workspace/build",
                    args_hash: "abc123",
                    risk_reason: "将修改工作区文件",
                    command_preview: &multiline_preview,
                },
                &props,
                theme,
                &noop,
            );
            let routed: Vec<flowy_agent::RoutedPendingCard> = (0..4)
                .map(|i| flowy_agent::RoutedPendingCard {
                    root_session_id: "s-test".into(),
                    owner_session_id: "s-test".into(),
                    owner_role: flowy_agent::SessionRole::Standard,
                    card: PendingCard::ToolApproval {
                        card_id: format!("stack-card-{i}"),
                        tool_name: "powershell".into(),
                        command_preview: multiline_preview.clone(),
                        args_hash: format!("hash-{i}"),
                        risk_reason: "修改工作区构建产物".into(),
                        target_summary: "workspace/build".into(),
                        created_at_ms: 1_760_000_000_000 + i,
                    },
                })
                .collect();
            let mut stack_props = props;
            stack_props.routed_cards = routed;
            let cards_stack =
                super::render_pending_cards_stack(&stack_props, theme, &noop);
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(disambig)
                .child(empty_disambig)
                .child(approval)
                .child(cards_stack)
        }
    }
    let panel_clone = panel.clone();
    let (_preview, preview_cx) =
        cx.add_window_view(|_, _| CardPreview { panel: panel_clone });
    preview_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        preview_cx
            .debug_bounds("chat-pending-disambig-card")
            .is_some(),
        "disambiguation card must paint"
    );
    assert!(
        preview_cx
            .debug_bounds("chat-pending-tool-approval-card")
            .is_some(),
        "tool approval card must paint"
    );
    let cmd_bounds = preview_cx
        .debug_bounds("tool-approval-preview")
        .expect("tool-approval-preview bounds");
    assert!(
        (cmd_bounds.size.height - px(140.)).abs() < px(1.)
            && cmd_bounds.size.width > px(100.),
        "multiline command preview ScrollArea must cap at 140px; got {:?}",
        cmd_bounds.size
    );
    let stack_bounds = preview_cx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack bounds");
    assert!(
        (stack_bounds.size.height - px(320.)).abs() < px(1.)
            && stack_bounds.size.width > px(200.),
        "pending-cards-stack ScrollArea must cap at 320px; got {:?}",
        stack_bounds.size
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn stop_handoff_slot_gates_on_stopped_status(cx: &mut gpui::TestAppContext) {
    let root = crate::test_support::temp_test_path("stop_handoff_status_gate");
    std::fs::create_dir_all(&root).unwrap();
    let (panel, view_cx) = cx.add_window_view(|window, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(view_cx, |panel, _| {
        panel.status = TurnStatus::Idle;
    });
    let manifest = StopHandoffManifest {
        modified_files: vec!["src/lib.rs".into()],
        verified_effects: vec!["unit tests".into()],
        pending_checks: vec!["final build".into()],
        rollback_hint: "card.stop_rollback_none".into(),
        ..StopHandoffManifest::default()
    };
    struct DirectHandoff {
        manifest: StopHandoffManifest,
    }
    impl gpui::Render for DirectHandoff {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            StopHandoffView::new(
                self.manifest.clone(),
                flowy_i18n::I18n::embedded("Flowy"),
            )
        }
    }
    let (_direct, direct_cx) =
        cx.add_window_view(|_, _| DirectHandoff { manifest });
    direct_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        direct_cx.debug_bounds("stop-handoff-card").is_some(),
        "StopHandoffView must paint stop-handoff-card for non-empty manifest"
    );

    struct SlotProbe {
        panel: gpui::Entity<StudioPanel>,
    }
    impl gpui::Render for SlotProbe {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            self.panel.read(cx).stop_handoff_slot()
        }
    }
    let panel_clone = panel.clone();
    let (_probe, probe_cx) =
        cx.add_window_view(|_, _| SlotProbe { panel: panel_clone });
    probe_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        probe_cx.debug_bounds("stop-handoff-card").is_none(),
        "stop_handoff_slot must stay empty while TurnStatus != Stopped"
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn pending_cards_stack_renders_scope_confirm_and_dispatches_approve_and_deny(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::{Arc, Mutex};

    let emitted: Arc<Mutex<Vec<PendingCardAction>>> =
        Arc::new(Mutex::new(Vec::new()));
    let emitted_c = Arc::clone(&emitted);
    let on_action: PendingCardActionHandler = Arc::new(move |action, _, _| {
        emitted_c.lock().expect("lock").push(action);
    });

    struct ScopeSlotPreview {
        on_action: PendingCardActionHandler,
    }

    impl gpui::Render for ScopeSlotPreview {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let theme = cx.theme();
            let props = PendingCardsSlotProps {
                routed_cards: vec![flowy_agent::RoutedPendingCard {
                    root_session_id: "r-scope".into(),
                    owner_session_id: "w-scope".into(),
                    owner_role: flowy_agent::SessionRole::Worker,
                    card: PendingCard::ScopeConfirm {
                        card_id: "scope-card-1".into(),
                        created_at_ms: 1_760_000_000_123,
                        ticket_id: "tkt-scope-1".into(),
                        task_id: "task-scope-1".into(),
                        tool_name: "write_file".into(),
                        root_dir: r"D:\Workspace\Demo".into(),
                        summary: "write_file: extra.md".into(),
                        reversibility:
                            flowy_agent::ActionReversibility::ReversibleLocalWrite,
                        targets: vec![flowy_agent::ScopeConfirmTargetRecord {
                            relative_path: "extra.md".into(),
                            byte_size: Some(42),
                            exists_on_disk: true,
                            expected_sha256: Some("abc".into()),
                        }],
                        is_frozen_inventory: true,
                        args_hash: "h-scope-1".into(),
                        allowed_write_targets: vec!["declared.md".into()],
                    },
                }],
                child_titles: std::collections::HashMap::new(),
                stale_notice: None,
                cardless_attentions: Vec::new(),
                selected_options: std::collections::HashMap::new(),
                resolving_sessions: std::collections::HashSet::new(),
                focused_card_id: None,
                focus_handles: std::collections::HashMap::new(),
                expanded_reason_keys: std::collections::HashSet::new(),
                dismissing_attentions: std::collections::HashSet::new(),
                scroll_handle: gpui::ScrollHandle::new(),
                collapsed: false,
                i18n: flowy_i18n::I18n::embedded("Flowy"),
            };
            div().w(px(640.)).child(super::render_pending_cards_stack(
                &props,
                theme,
                &self.on_action,
            ))
        }
    }

    let (_view, vcx) = cx.add_window_view(|_, cx| {
        let _ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        ScopeSlotPreview { on_action }
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        vcx.debug_bounds("chat-scope-confirm-card").is_some(),
        "PendingCard::ScopeConfirm must render ScopeConfirmCard in stack"
    );
    let approve = vcx
        .debug_bounds("scope-confirm-approve")
        .expect("approve button painted");
    let cancel = vcx
        .debug_bounds("scope-confirm-cancel")
        .expect("cancel button painted");
    vcx.simulate_click(approve.center(), gpui::Modifiers::none());
    vcx.simulate_click(cancel.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    let actions = emitted.lock().expect("lock").clone();
    assert_eq!(
        actions,
        vec![
            PendingCardAction::ResolveCard {
                session_id: "w-scope".into(),
                root_session_id: "r-scope".into(),
                card_id: "scope-card-1".into(),
                selection: CardSelection::ApproveScope {
                    ticket_id: "tkt-scope-1".into(),
                },
            },
            PendingCardAction::ResolveCard {
                session_id: "w-scope".into(),
                root_session_id: "r-scope".into(),
                card_id: "scope-card-1".into(),
                selection: CardSelection::DenyScope {
                    ticket_id: "tkt-scope-1".into(),
                    reason: None,
                },
            },
        ]
    );
}

#[test]
fn prepare_card_selection_validates_scope_confirm_ticket_and_card_presence() {
    let dir = std::env::temp_dir()
        .join(format!("flowy-studio-prepare-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let handle = AgentHandle::with_config(
        dir.clone(),
        flowy_agent::LlmConfig::default(),
    );
    let sid = handle.create_home_session().expect("session");
    assert_eq!(
        prepare_card_selection(
            &handle,
            &sid,
            &sid,
            "missing-card",
            CardSelection::ApproveScope {
                ticket_id: "tkt-1".into(),
            },
        ),
        Err("notice.card_not_found")
    );
    assert_eq!(
        prepare_card_selection(
            &handle,
            &sid,
            &sid,
            "missing-card",
            CardSelection::DenyScope {
                ticket_id: "tkt-1".into(),
                reason: None,
            },
        ),
        Err("notice.card_not_found")
    );
    assert_eq!(tool_approval_args_hash(&handle, &sid, "missing-card"), None);
    drop(handle);
    let _ = std::fs::remove_dir_all(&dir);
}
