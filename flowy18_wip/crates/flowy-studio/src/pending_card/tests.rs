use super::handoff::localize_rollback_hint;
use super::*;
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
            let disambig = self.panel.update(cx, |panel, cx| {
                panel.render_disambiguation_card(
                    "s-test",
                    "s-test",
                    None,
                    "card-disambig",
                    "把刚才那份的报价改成 32 万元",
                    "我只改你选的那份，其余保持 30 万元",
                    &[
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
                    true,
                    cx,
                )
            });
            let empty_disambig = self.panel.update(cx, |panel, cx| {
                panel.render_disambiguation_card(
                    "s-test",
                    "s-test",
                    None,
                    "card-disambig-empty",
                    "empty options guard",
                    "",
                    &[],
                    false,
                    cx,
                )
            });
            let multiline_preview = (0..18)
                .map(|i| format!("echo step_{i} ./dist/asset_{i}.txt"))
                .collect::<Vec<_>>()
                .join("\n");
            let approval = self.panel.update(cx, |panel, cx| {
                panel.render_tool_approval_card(
                    "s-test",
                    "s-test",
                    None,
                    "card-tool",
                    "powershell",
                    "workspace/build",
                    "abc123",
                    "将修改工作区文件",
                    &multiline_preview,
                    cx,
                )
            });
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
            let cards_stack = self.panel.update(cx, |panel, cx| {
                panel.render_pending_cards_stack("s-test", routed, cx)
            });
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
