use super::super::*;
use gpui::{AppContext as _, Focusable as _, TestAppContext, px, size};
use gpui_kit::test::TestQueryExt;

fn seed_nv_and_revisable_works(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-rev",
            "sessions": [
                {
                    "id": "r-rev",
                    "title": "修订测试主对话",
                    "titled": true,
                    "updated_at": 500,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "card-live-1",
                            "created_at_ms": 500,
                            "prompt": "请选择修订目标",
                            "impact_boundary": "仅修改目标稿件",
                            "options": [
                                {
                                    "object_id": "opt-a",
                                    "label": "方案 A",
                                    "kind": "record",
                                    "extension": "md",
                                    "anchor_summary": "A 稿"
                                }
                            ],
                            "allow_multi": false
                        }
                    ],
                    "messages": [
                        {
                            "id": "r-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "推进修订测试"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "r-a1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已拆分任务。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-nv",
                    "title": "待核实外部写入工单",
                    "titled": true,
                    "updated_at": 510,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_write",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {
                        "sub-nv": {"kind": "partial", "missing": ["外部回执核实"]}
                    },
                    "messages": [
                        {
                            "id": "sub-nv",
                            "role": "user",
                            "content": [{"type": "text", "text": "同步外部记录"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-ok",
                    "title": "可修订分析工单",
                    "titled": true,
                    "updated_at": 520,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": [
                        {
                            "id": "sub-ok",
                            "role": "user",
                            "content": [{"type": "text", "text": "分析核心数据"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "r-other",
                    "title": "另一主对话",
                    "titled": true,
                    "updated_at": 400,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "ro-u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "其他事项"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let queue = flowy_agent::AcceptanceQueue::new(root.to_path_buf());
    let now = 1_760_000_000_000_u64;
    let nv_rcpt = queue
        .accept_strict("w-nv", "同步外部记录", Some("req-nv-1"), now)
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
                call_id: "eff-nv-1".into(),
                tool_name: "external_sync".into(),
                target_summary: "sync".into(),
                args_hash: "hash-nv".into(),
                isolated_staging: false,
                outcome: flowy_agent::EffectOutcome::Unknown,
            },
            now,
        )
        .expect("record external effect");
    queue
        .bury_needs_verification(&nv_rcpt.id, "外部副作用结果未知", now + 1)
        .expect("bury nv");
}

#[gpui::test]
fn ui0b_needs_verification_blocks_begin_revision_enter_and_stop(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0b-nv-block");
    seed_nv_and_revisable_works(&root);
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
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.agent.bind_opus_for_test("r-rev").unwrap();
        panel.open_session("r-rev", cx);
        panel.sync_receipts();
        panel.refresh_board_snapshot(cx);

        // 1. begin_work_revision must fail closed on NeedsVerification work.
        panel.begin_work_revision("r-rev", "w-nv", "待核实外部写入工单".into(), cx);
        assert!(
            panel.revision_target.is_none(),
            "NeedsVerification work must NEVER arm composer revision_target"
        );
        assert_eq!(
            panel.notice,
            Some("notice.retry_needs_verification"),
            "blocking NeedsVerification revision must surface explicit reason notice"
        );

        // 2. Even if a stale revision_target points at w-nv, send_prompt (Enter) must reject and keep draft.
        panel.revision_target = Some(crate::composer::ActiveRevisionTarget {
            root_session_id: "r-rev".into(),
            work_id: "w-nv".into(),
            label: "待核实外部写入工单".into(),
        });
        panel.fill_prompt("强行改派内容", cx);
        panel.send_prompt(cx);
        assert_eq!(
            panel.notice,
            Some("notice.retry_needs_verification"),
            "stale callback / Enter on NeedsVerification must fail closed"
        );
        assert_eq!(
            panel.prompt_text(cx),
            "强行改派内容",
            "blocked revision must NOT destroy user draft"
        );

        // 3. Main-stage view of w-nv must expose read-only NeedsVerification banner and zero revise/stop buttons.
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-nv",
            "待核实外部写入工单".into(),
            cx,
        ));
        let caps = panel.active_work_capabilities();
        assert!(caps.is_needs_verification);
        assert!(!caps.can_revise);
        assert!(!caps.can_stop);
        assert!(!caps.can_resolve_card);
        assert!(caps.can_inspect_reason);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("work-stage-nv-banner").is_some(),
        "NeedsVerification work must display explicit read-only banner"
    );
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn history_and_stale_revision_targets_never_start_new_work(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ordinary-revision-retired");
    seed_nv_and_revisable_works(&root);
    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let (calls, _) = install_revision_recorder(&panel, vcx);
    panel.update(vcx, |p, cx| {
        p.agent.set_creation_enabled(true);
        p.open_session("r-rev", cx);
        p.begin_work_revision("r-rev", "w-ok", "旧工单".into(), cx);
        assert_eq!(p.notice, Some("chat.legacy_session_handoff_hint"));
        assert!(p.revision_target.is_none());
        assert!(p.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "旧工单".into(),
            cx
        ));
        assert!(!p.active_work_capabilities().can_revise);
        assert!(p.revision_target.is_none());
        let stale = crate::composer::ActiveRevisionTarget {
            root_session_id: "r-rev".into(),
            work_id: "w-ok".into(),
            label: "旧工单".into(),
        };
        // A stale Enter and an explicit retry must both recheck ownership.
        p.revision_target = Some(stale.clone());
        p.fill_prompt("保留这份草稿", cx);
        p.send_prompt(cx);
        assert_eq!(p.notice, Some("chat.legacy_session_handoff_hint"));
        assert_eq!(p.prompt_text(cx), "保留这份草稿");
        assert!(!p.dispatch_work_revision(
            stale.clone(),
            "draft".into(),
            "draft".into(),
            cx
        ));
        p.agent.bind_opus_for_test("r-rev").unwrap();
        p.agent.set_creation_enabled(false);
        assert!(!p.dispatch_work_revision(
            stale.clone(),
            "draft".into(),
            "draft".into(),
            cx
        ));
        p.agent.set_creation_enabled(true);
        p.open_session("r-other", cx);
        assert!(!p.dispatch_work_revision(
            stale,
            "draft".into(),
            "draft".into(),
            cx
        ));
        assert!(p.work_stage.revisions.phase("r-rev", "w-ok").is_none());
    });
    assert!(calls.lock().unwrap().is_empty());
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0b_failed_revision_preserves_draft_until_settled(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("ui0b-fail-preserve");
    seed_nv_and_revisable_works(&root);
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
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("r-rev", cx);
        panel.agent.bind_opus_for_test("r-rev").unwrap();
        // Point revision target at a nonexistent worker so real revise_work returns Err.
        panel.revision_target = Some(crate::composer::ActiveRevisionTarget {
            root_session_id: "r-rev".into(),
            work_id: "w-missing-fail".into(),
            label: "失效目标".into(),
        });
        panel.fill_prompt("必须保留的修订草稿内容", cx);
        panel.send_prompt(cx);
    });
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.prompt_text(cx),
            "必须保留的修订草稿内容",
            "explicit revision failure must preserve user's revision draft instead of wiping it upfront"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ui0b_decision_card_resolution_verifies_live_card_id_owner_and_options(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0b-card-live-verify");
    seed_nv_and_revisable_works(&root);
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
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("r-rev", cx);

        // Stale / missing card_id must fail fast.
        let stale = crate::pending_card::prepare_card_selection(
            &panel.agent,
            "r-rev",
            "r-rev",
            "card-stale-999",
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-a".into()],
            },
        );
        assert_eq!(
            stale,
            Err("notice.card_not_found"),
            "stale disambiguation card_id must fail live verification"
        );

        // Invalid option id not in live card must fail fast.
        let bad_opt = crate::pending_card::prepare_card_selection(
            &panel.agent,
            "r-rev",
            "r-rev",
            "card-live-1",
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-ghost".into()],
            },
        );
        assert_eq!(
            bad_opt,
            Err("notice.card_selection_invalid"),
            "unknown disambiguation option id must fail live verification"
        );

        // Valid live card + owner + option must succeed.
        let ok = crate::pending_card::prepare_card_selection(
            &panel.agent,
            "r-rev",
            "r-rev",
            "card-live-1",
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-a".into()],
            },
        );
        assert!(ok.is_ok(), "live matching card must pass verification");
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn assignment_revision_refusal_is_not_a_stop_confirmation() {
    use crate::work_stage::{
        RevisionSettleDecision, RevisionSubmitGate, WorkRevisionLedger,
    };
    let mut ledger = WorkRevisionLedger::default();
    let RevisionSubmitGate::Dispatch {
        req_id, generation, ..
    } = ledger.prepare_submit("router", "worker", "只读 A.txt", "只读 A.txt")
    else {
        panic!("revision was not submitted")
    };
    assert!(matches!(
        ledger.settle_dispatch(
            "router",
            "worker",
            generation,
            &req_id,
            Err("ASSIGNMENT_CONFLICT")
        ),
        RevisionSettleDecision::Failed {
            reason_key: "work_stage.revision_assignment_conflict"
        }
    ));
    let RevisionSubmitGate::Dispatch {
        req_id, generation, ..
    } = ledger.prepare_submit("router", "worker", "另存 B.txt", "另存 B.txt")
    else {
        panic!("edited draft was not submitted")
    };
    assert!(matches!(
        ledger.settle_dispatch(
            "router",
            "worker",
            generation,
            &req_id,
            Err("WORK_QUEUE_FULL")
        ),
        RevisionSettleDecision::Failed {
            reason_key: "work_stage.revision_queue_full"
        }
    ));
}

#[test]
fn ui0b_double_enter_retry_same_req_id_edit_new_req_id_and_unknown_guard() {
    use crate::work_stage::{
        RevisionSettleDecision, RevisionSubmitGate, WorkRevisionLedger,
        WorkRevisionPhase,
    };

    let mut ledger = WorkRevisionLedger::default();

    // 1. Initial dispatch mints req_id #1 and enters Submitting.
    let (req1, gen1) =
        match ledger.prepare_submit("r-1", "w-1", "改第 2 页", "改第 2 页")
        {
            RevisionSubmitGate::Dispatch {
                req_id,
                edit_rev,
                generation,
            } => {
                assert_eq!(edit_rev, 1);
                (req_id, generation)
            }
            other => panic!("expected Dispatch, got {other:?}"),
        };

    // 2. Double-Enter while Submitting dispatches 0 extra requests.
    assert_eq!(
        ledger.prepare_submit("r-1", "w-1", "改第 2 页", "改第 2 页"),
        RevisionSubmitGate::AlreadyInFlight {
            req_id: req1.clone()
        }
    );

    // 3. Explicit failure keeps text and req_id #1.
    assert_eq!(
        ledger.settle_dispatch(
            "r-1",
            "w-1",
            gen1,
            &req1,
            Err("notice.agent_failed"),
        ),
        RevisionSettleDecision::Failed {
            reason_key: "notice.agent_failed"
        }
    );

    // 4. Retrying IDENTICAL text reuses the exact same req_id #1 and edit_rev 1.
    let (req_retry, gen_retry) =
        match ledger.prepare_submit("r-1", "w-1", "改第 2 页", "改第 2 页")
        {
            RevisionSubmitGate::Dispatch {
                req_id,
                edit_rev,
                generation,
            } => {
                assert_eq!(req_id, req1, "identical retry MUST reuse req_id");
                assert_eq!(edit_rev, 1);
                (req_id, generation)
            }
            other => panic!("expected identical retry Dispatch, got {other:?}"),
        };

    // 5. Fail again, then EDIT draft text -> bumps edit_rev and mints a NEW req_id #2.
    let _ = ledger.settle_dispatch(
        "r-1",
        "w-1",
        gen_retry,
        &req_retry,
        Err("notice.agent_failed"),
    );
    ledger.note_draft_edited(
        "r-1",
        "w-1",
        "改第 2 页并补充预算口径",
        &crate::work_stage::DraftAttachmentSignature::default(),
    );
    let (req2, gen2) = match ledger.prepare_submit(
        "r-1",
        "w-1",
        "改第 2 页并补充预算口径",
        "改第 2 页并补充预算口径",
    ) {
        RevisionSubmitGate::Dispatch {
            req_id,
            edit_rev,
            generation,
        } => {
            assert_ne!(
                req_id, req1,
                "edited revision draft MUST mint a brand-new req_id"
            );
            assert!(edit_rev >= 2);
            (req_id, generation)
        }
        other => panic!("expected edited Dispatch, got {other:?}"),
    };

    // 6. Uncertain/Unknown outcome enters PendingCheck and REFUSES auto-resend.
    assert_eq!(
        ledger.settle_dispatch(
            "r-1",
            "w-1",
            gen2,
            &req2,
            Err("notice.receipt_quarantined"),
        ),
        RevisionSettleDecision::Unknown {
            reason_key: "notice.receipt_quarantined"
        }
    );
    assert!(matches!(
        ledger.phase("r-1", "w-1"),
        Some(WorkRevisionPhase::Unknown { .. })
    ));
    assert_eq!(
        ledger.prepare_submit(
            "r-1",
            "w-1",
            "改第 2 页并补充预算口径",
            "改第 2 页并补充预算口径"
        ),
        RevisionSubmitGate::BlockedUnknownPendingCheck {
            req_id: req2,
            reason_key: "notice.receipt_quarantined"
        }
    );
}

#[gpui::test]
fn ui0b_late_revision_callback_after_switch_edit_or_stop_never_clobbers_or_revives(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("ui0b-late-callback");
    seed_nv_and_revisable_works(&root);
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
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("r-rev", cx);

        panel.agent.bind_opus_for_test("r-rev").unwrap();
        // Case A: Prepare revision on (r-rev, w-ok), then switch to r-other & type a new draft.
        let (req_a, gen_a) = match panel.work_stage.revisions.prepare_submit(
            "r-rev",
            "w-ok",
            "旧工单修订",
            "旧工单修订",
        ) {
            crate::work_stage::RevisionSubmitGate::Dispatch {
                req_id,
                generation,
                ..
            } => (req_id, generation),
            other => panic!("expected dispatch, got {other:?}"),
        };
        panel.open_session("r-other", cx);
        panel.fill_prompt("另一对话的新草稿-绝不能被清空", cx);

        // Late Accepted callback for (r-rev, w-ok) arrives while user is on r-other.
        panel.settle_work_revision_outcome(
            "r-rev",
            "w-ok",
            gen_a,
            &req_a,
            Ok(flowy_agent::DispatchWorkResult {
                work_id: "w-ok".into(),
                receipt_id: "rcpt-late-a".into(),
                status: "queued".into(),
                access_mode: flowy_agent::WorkAccessMode::ReadOnly,
                deduplicated: false,
            }),
            cx,
        );
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some("r-other"),
            "late callback must NEVER steal focus or switch active root session"
        );
        assert_eq!(
            panel.prompt_text(cx),
            "另一对话的新草稿-绝不能被清空",
            "late callback must NEVER clobber active composer draft in another session"
        );
        assert!(matches!(
            panel.work_stage.revisions.phase("r-rev", "w-ok"),
            Some(crate::work_stage::WorkRevisionPhase::Accepted { ref receipt_id, .. })
                if receipt_id == "rcpt-late-a"
        ));

        // Case B: Prepare another revision on (r-rev, w-ok), then STOP the worker before late callback returns.
        let (req_b, gen_b) = match panel.work_stage.revisions.prepare_submit(
            "r-rev",
            "w-ok",
            "停止前的改派",
            "停止前的改派",
        ) {
            crate::work_stage::RevisionSubmitGate::Dispatch {
                req_id,
                generation,
                ..
            } => (req_id, generation),
            other => panic!("expected dispatch, got {other:?}"),
        };
        panel.work_stage.revisions.mark_stopped("r-rev", "w-ok");
        panel.settle_work_revision_outcome(
            "r-rev",
            "w-ok",
            gen_b,
            &req_b,
            Ok(flowy_agent::DispatchWorkResult {
                work_id: "w-ok".into(),
                receipt_id: "rcpt-revive-attempt".into(),
                status: "running".into(),
                access_mode: flowy_agent::WorkAccessMode::ReadOnly,
                deduplicated: false,
            }),
            cx,
        );
        assert_eq!(
            panel.work_stage.revisions.phase("r-rev", "w-ok"),
            Some(crate::work_stage::WorkRevisionPhase::Idle),
            "late callback after stop must NEVER revive a stopped work revision"
        );

        // Case C: After stop/Idle, submitting the exact same text MUST mint a fresh req_id.
        let req_after_stop = match panel.work_stage.revisions.prepare_submit(
            "r-rev",
            "w-ok",
            "停止前的改派",
            "停止前的改派",
        ) {
            crate::work_stage::RevisionSubmitGate::Dispatch { req_id, .. } => {
                req_id
            }
            other => panic!("expected fresh dispatch after stop, got {other:?}"),
        };
        assert_ne!(
            req_after_stop, req_b,
            "new revision after stopped/Idle must mint a fresh req_id instead of reusing settled req_id"
        );

        // Case D: stop_session_turn on a NeedsVerification worker fails closed.
        panel.emit_notice(None, cx);
        panel.stop_session_turn("w-nv", cx);
        assert_eq!(
            panel.notice,
            Some("notice.retry_needs_verification"),
            "stop_session_turn must enforce NeedsVerification lockout"
        );

        // Case E: Entering Work clears Router's draft from the Work composer and
        // returning to Router restores Router's draft while clearing revision_target.
        panel.work_stage.revisions.mark_stopped("r-rev", "w-ok");
        panel.work_stage.revisions.clear_draft("r-rev", "w-ok");
        panel.open_session("r-rev", cx);
        panel.return_to_router_stage(cx);
        panel.fill_prompt("总管专属草稿不可串入工单", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订工单".to_owned(),
            cx,
        ));
        assert_eq!(
            super::visible_prompt(panel, cx),
            "",
            "entering Work stage must clear Router draft from composer to prevent accidental revise_work"
        );
        panel.begin_work_revision("r-rev", "w-ok", "可修订工单".to_owned(), cx);
        assert!(panel.revision_target.is_some());
        panel.return_to_router_stage(cx);
        assert!(
            panel.revision_target.is_none(),
            "returning to Router must clear revision_target"
        );
        assert_eq!(
            super::visible_prompt(panel, cx),
            "总管专属草稿不可串入工单",
            "returning to Router must restore Router's own draft"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RecordedRevisionCall {
    pub(super) root_id: String,
    pub(super) work_id: String,
    pub(super) body: String,
    pub(super) req_id: String,
}

type RevResult = Result<flowy_agent::DispatchWorkResult, &'static str>;

struct TestDeferred(
    std::sync::Arc<
        std::sync::Mutex<(Option<RevResult>, Option<std::task::Waker>)>,
    >,
);

impl std::future::Future for TestDeferred {
    type Output = RevResult;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let mut guard = self.0.lock().expect("deferred lock");
        if let Some(val) = guard.0.take() {
            std::task::Poll::Ready(val)
        } else {
            guard.1 = Some(cx.waker().clone());
            std::task::Poll::Pending
        }
    }
}

pub(super) struct DeferredSender(
    std::sync::Arc<
        std::sync::Mutex<(Option<RevResult>, Option<std::task::Waker>)>,
    >,
);

impl DeferredSender {
    pub(super) fn resolve(self, value: RevResult) {
        let mut guard = self.0.lock().expect("deferred lock");
        guard.0 = Some(value);
        if let Some(waker) = guard.1.take() {
            waker.wake();
        }
    }
}

fn new_deferred() -> (TestDeferred, DeferredSender) {
    let shared = std::sync::Arc::new(std::sync::Mutex::new((None, None)));
    (TestDeferred(shared.clone()), DeferredSender(shared))
}

pub(super) type RevisionCalls =
    std::sync::Arc<std::sync::Mutex<Vec<RecordedRevisionCall>>>;
pub(super) type RevisionSenders =
    std::sync::Arc<std::sync::Mutex<Vec<DeferredSender>>>;

pub(super) fn install_revision_recorder(
    panel: &gpui::Entity<StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
) -> (RevisionCalls, RevisionSenders) {
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let senders = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let bg = vcx.background_executor.clone();
    let calls_ref = calls.clone();
    let senders_ref = senders.clone();
    panel.update(vcx, |panel, _| {
        panel.revision_dispatch_observer = Some(std::sync::Arc::new(
            move |root_id, work_id, body, req_id| {
                calls_ref.lock().expect("calls").push(RecordedRevisionCall {
                    root_id: root_id.to_owned(),
                    work_id: work_id.to_owned(),
                    body: body.to_owned(),
                    req_id: req_id.to_owned(),
                });
                let (fut, tx) = new_deferred();
                senders_ref.lock().expect("senders").push(tx);
                bg.spawn(fut)
            },
        ));
    });
    (calls, senders)
}

fn type_in_prompt(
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
        // Update outside `panel.update` so GPUI delivers `InputEvent::Change`
        // to both `StudioPanel` and `ComposerView` just like real user input.
        prompt.update(cx, |ed, cx| {
            ed.set_value(text, window, cx);
        });
    });
    vcx.run_until_parked();
}

pub(super) fn draw_settled(vcx: &mut gpui::VisualTestContext) {
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

pub(super) fn wait_ready(
    panel: &gpui::Entity<StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
) {
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.agent.bind_opus_for_test("r-rev").unwrap();
    });
    draw_settled(vcx);
}

fn visible_retry_button(
    panel: &gpui::Entity<StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    let label =
        vcx.read_entity(panel, |p, _| p.i18n.t("work_stage.revision_retry"));
    vcx.update(|window, _| {
        window
            .find_all_by_label(&label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .map(|el| el.bounds())
    })
}

pub(super) fn ok_dispatch(
    work_id: &str,
    receipt_id: &str,
) -> flowy_agent::DispatchWorkResult {
    flowy_agent::DispatchWorkResult {
        work_id: work_id.to_owned(),
        receipt_id: receipt_id.to_owned(),
        status: "queued".to_owned(),
        access_mode: flowy_agent::WorkAccessMode::ReadOnly,
        deduplicated: false,
    }
}

#[gpui::test]
fn r1_inflight_edit_a_to_b_fail_withdraws_stale_retry_and_sends_b_new_id(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r1-a-to-b-fail");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    // 1. Type "修订A" and submit while keeping dispatch in flight.
    type_in_prompt(&panel, vcx, "修订A");
    panel.update(vcx, StudioPanel::send_prompt);
    // Double-Enter while Submitting must dispatch zero extra requests.
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req1 = {
        let guard = calls.lock().unwrap();
        assert_eq!(guard.len(), 1, "double-Enter must only dispatch once");
        assert_eq!(guard[0].body, "修订A");
        guard[0].req_id.clone()
    };

    // 2. While "修订A" is in flight, edit editor to "修订B".
    type_in_prompt(&panel, vcx, "修订B");
    let other_focus = vcx.update(|window, cx| {
        let h = cx.focus_handle();
        h.focus(window, cx);
        h
    });

    // 3. Fail "修订A" explicitly.
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    assert_eq!(
        vcx.update(|w, cx| w.focused(cx)),
        Some(other_focus),
        "settlement must not steal focus"
    );
    assert_eq!(
        vcx.read_entity(&panel, super::visible_prompt),
        "修订B",
        "edited draft B must survive A's failure"
    );
    assert!(
        visible_retry_button(&panel, vcx).is_none(),
        "stale retry button for A must be withdrawn after draft was edited to B"
    );
    // Even if a stale RetryRevision click arrives for (req1, edit_rev=1), it must be rejected.
    panel.update(vcx, |panel, cx| {
        panel.handle_work_stage_action(
            crate::work_stage::WorkStageAction::RetryRevision {
                root_session_id: "r-rev".into(),
                work_id: "w-ok".into(),
                req_id: req1.clone(),
                edit_rev: 1,
            },
            cx,
        );
    });
    draw_settled(vcx);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "stale RetryRevision click with old (req1, 1) must be rejected with 0 extra dispatches"
    );

    // 4. Submitting "修订B" must dispatch B with a brand-new req_id.
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req2 = {
        let guard = calls.lock().unwrap();
        assert_eq!(guard.len(), 2);
        assert_eq!(guard[1].body, "修订B");
        assert_ne!(
            guard[1].req_id, req1,
            "resubmitting edited B must mint a fresh req_id"
        );
        guard[1].req_id.clone()
    };

    // 5. Fail B WITHOUT editing -> real retry button IS visible and reuses req2.
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    let retry_bounds = visible_retry_button(&panel, vcx)
        .expect("unedited failed revision must show retry button");
    vcx.simulate_click(retry_bounds.center(), gpui::Modifiers::none());
    draw_settled(vcx);
    {
        let guard = calls.lock().unwrap();
        assert_eq!(guard.len(), 3, "clicking real retry button must dispatch");
        assert_eq!(guard[2].body, "修订B");
        assert_eq!(
            guard[2].req_id, req2,
            "unedited retry must reuse the exact same req_id"
        );
    }

    // 6. Unknown outcome stays PendingCheck even after editing and forbids resend.
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.receipt_quarantined"));
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "修订C");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(
        calls.lock().unwrap().len(),
        3,
        "Unknown phase must forbid automatic/manual resend before receipt check"
    );
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "修订C");

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r1_inflight_aba_whitespace_and_switch_reenter_honor_draft_epoch(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r1-aba-ws-switch");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    // Subcase 1: A -> B -> A while A is in flight, then A is Accepted.
    type_in_prompt(&panel, vcx, "A");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "B");
    type_in_prompt(&panel, vcx, "A");
    let prompt_focus =
        vcx.read_entity(&panel, |p, cx| p.prompt.read(cx).focus_handle(cx));
    vcx.update(|w, cx| prompt_focus.focus(w, cx));
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-aba")));
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert!(
            matches!(
                p.work_stage.revisions.phase("r-rev", "w-ok"),
                Some(crate::work_stage::WorkRevisionPhase::Accepted {
                    ref receipt_id,
                    ..
                }) if receipt_id == "rcpt-aba"
            ),
            "continuous edits must NOT block the original request from settling"
        );
        assert_eq!(
            super::visible_prompt(p, cx),
            "A",
            "A -> B -> A edited draft has a newer epoch and must NOT be cleared on A's acceptance"
        );
    });
    assert_eq!(vcx.update(|w, cx| w.focused(cx)), Some(prompt_focus));

    // Subcase 2: Whitespace-only edit ("A" -> "A ") while in flight.
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req_ws1 = calls.lock().unwrap()[1].req_id.clone();
    type_in_prompt(&panel, vcx, "A ");
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    assert!(
        visible_retry_button(&panel, vcx).is_none(),
        "whitespace-only edit must invalidate the old retry button"
    );
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A ");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req_ws2 = calls.lock().unwrap()[2].req_id.clone();
    assert_ne!(
        req_ws2, req_ws1,
        "submitting after whitespace-only edit must mint a fresh req_id"
    );

    // Subcase 3: Switch away and re-enter with unedited failed draft -> still reuses req_ws2.
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    panel.update(vcx, StudioPanel::return_to_router_stage);
    draw_settled(vcx);
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A ");
    let retry_bounds = visible_retry_button(&panel, vcx)
        .expect("re-entering unedited failed draft must preserve retry button");
    vcx.simulate_click(retry_bounds.center(), gpui::Modifiers::none());
    draw_settled(vcx);
    assert_eq!(
        calls.lock().unwrap()[3].req_id,
        req_ws2,
        "retrying after switch/re-enter without edits must still reuse req_ws2"
    );

    // Subcase 4: Accept in background while viewing Router -> Router stays untouched,
    // and re-entering w-ok clears the already-accepted unedited draft.
    panel.update(vcx, StudioPanel::return_to_router_stage);
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "总管草稿");
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-ws2")));
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "总管草稿");
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(
        vcx.read_entity(&panel, super::visible_prompt),
        "",
        "unedited draft accepted while away must be cleared on re-enter"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r1_l2_double_space_begin_revision_bg_clear_and_terminal_unknown_reconcile(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r1-l2-edges");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    // L2 #4: Double space compiles to single space ("fix page 2"), yet draft_rev,
    // retry button, req_id reuse, and post-accept clear must stay intact.
    type_in_prompt(&panel, vcx, "fix  page 2");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req_ds = {
        let g = calls.lock().unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].body, "fix page 2");
        g[0].req_id.clone()
    };
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    assert!(
        visible_retry_button(&panel, vcx).is_some(),
        "unedited double-space failed revision must keep its retry button"
    );

    // L2 #5 + Adv #2: Return to Router, edit Router draft, reject off-view RetryRevision,
    // then call begin_work_revision from Router -> must enter w-ok, preserve Router draft,
    // and keep w-ok's Failed state & retryable req_id intact.
    panel.update(vcx, StudioPanel::return_to_router_stage);
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "总管草稿不可被污染");
    panel.update(vcx, |panel, cx| {
        panel.handle_work_stage_action(
            crate::work_stage::WorkStageAction::RetryRevision {
                root_session_id: "r-rev".into(),
                work_id: "w-ok".into(),
                req_id: req_ds.clone(),
                edit_rev: 1,
            },
            cx,
        );
    });
    draw_settled(vcx);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "off-view RetryRevision dropped"
    );
    panel.update(vcx, |panel, cx| {
        panel.begin_work_revision("r-rev", "w-ok", "可修订分析工单".into(), cx);
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.work_stage.active_view.work_id(), Some("w-ok"));
        assert_eq!(super::visible_prompt(p, cx), "fix  page 2");
        assert!(matches!(
            p.work_stage.revisions.phase("r-rev", "w-ok"),
            Some(crate::work_stage::WorkRevisionPhase::Failed { .. })
        ));
    });
    let retry_bounds = visible_retry_button(&panel, vcx).expect(
        "begin_work_revision from Router must preserve Failed retry button",
    );
    vcx.simulate_click(retry_bounds.center(), gpui::Modifiers::none());
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(calls.lock().unwrap()[1].req_id, req_ds);
    assert_eq!(calls.lock().unwrap()[1].body, "fix page 2");

    // Return to Router (empty tray) and accept in background -> L2 #6 clears disk draft immediately!
    panel.update(vcx, StudioPanel::return_to_router_stage);
    draw_settled(vcx);
    assert_eq!(
        vcx.read_entity(&panel, super::visible_prompt),
        "总管草稿不可被污染"
    );
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-ds")));
    draw_settled(vcx);
    let (reloaded, _) = flowy_composer::ComposerDraftStore::load(&root);
    assert!(
        reloaded
            .chat_draft_for(&crate::work_stage::work_draft_key("r-rev", "w-ok"))
            .is_none(),
        "background accept with empty tray must immediately purge persisted Work draft"
    );
    assert_eq!(
        reloaded.chat_draft_for("r-rev").map(|d| d.text.as_str()),
        Some("总管草稿不可被污染")
    );

    // L2 #9: Unknown revision whose receipt already completed (excluded from visible())
    // must reconcile cleanly to Idle via sync_receipts instead of locking forever.
    panel.update(vcx, |panel, _cx| {
        let (req_u, gen_u) = match panel.work_stage.revisions.prepare_submit(
            "r-rev",
            "w-ok",
            "未知终态测试",
            "未知终态测试",
        ) {
            crate::work_stage::RevisionSubmitGate::Dispatch {
                req_id,
                generation,
                ..
            } => (req_id, generation),
            other => panic!("expected dispatch, got {other:?}"),
        };
        let _ = panel.work_stage.revisions.settle_dispatch(
            "r-rev",
            "w-ok",
            gen_u,
            &req_u,
            Err("notice.receipt_quarantined"),
        );
        let queue = flowy_agent::AcceptanceQueue::new(root.clone());
        let now = 1_760_000_000_500_u64;
        let rcpt = queue
            .accept_strict("w-ok", "未知终态测试", Some(&req_u), now)
            .expect("accept unknown");
        queue
            .take(&rcpt.id, "att-u-1", now, 60_000)
            .expect("take")
            .expect("claimed");
        queue
            .complete(&rcpt.id, "att-u-1", now + 1)
            .expect("complete");
        panel.sync_receipts();
        assert_eq!(
            panel.work_stage.revisions.phase("r-rev", "w-ok"),
            Some(crate::work_stage::WorkRevisionPhase::Idle),
            "completed receipt excluded from visible() must clear Unknown phase"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn attach_local_file_in_test(
    panel: &gpui::Entity<StudioPanel>,
    vcx: &mut gpui::VisualTestContext,
    path: &std::path::Path,
) {
    let path = path.to_path_buf();
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, cx| {
                composer.insert_local_files(vec![path], window, cx);
            });
        });
    });
}

pub(super) fn tray_len(p: &StudioPanel, cx: &gpui::App) -> usize {
    p.composer.read(cx).host().attachment_tray().items().len()
}

pub(super) fn seed_two_revisable_works(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-rev",
            "sessions": [
                {
                    "id": "r-rev",
                    "title": "双工单修订主对话",
                    "titled": true,
                    "updated_at": 500,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "r-u1",
                        "role": "user",
                        "content": [{"type": "text", "text": "推进双工单修订"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-ok",
                    "title": "工单一",
                    "titled": true,
                    "updated_at": 510,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": [{
                        "id": "w1-u1",
                        "role": "user",
                        "content": [{"type": "text", "text": "任务一"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-ok-2",
                    "title": "工单二",
                    "titled": true,
                    "updated_at": 520,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": [{
                        "id": "w2-u1",
                        "role": "user",
                        "content": [{"type": "text", "text": "任务二"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[gpui::test]
fn r4_failed_revision_then_add_attachment_blocks_stale_retry_and_send(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r4-fail-add-attachment");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    // 1. Submit "A" and fail explicitly.
    type_in_prompt(&panel, vcx, "A");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req1 = {
        let g = calls.lock().unwrap();
        assert_eq!(g.len(), 1);
        g[0].req_id.clone()
    };
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Err("notice.agent_failed"));
    draw_settled(vcx);
    assert!(visible_retry_button(&panel, vcx).is_some());

    // 2. Add attachment after failure, then immediately click stale RetryRevision.
    let attach = root.join("next.txt");
    std::fs::write(&attach, "attachment body").unwrap();
    attach_local_file_in_test(&panel, vcx, &attach);
    panel.update(vcx, |panel, cx| {
        panel.handle_work_stage_action(
            crate::work_stage::WorkStageAction::RetryRevision {
                root_session_id: "r-rev".into(),
                work_id: "w-ok".into(),
                req_id: req1.clone(),
                edit_rev: 1,
            },
            cx,
        );
    });
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "stale RetryRevision must not bypass attachment block"
    );
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(
            p.notice,
            Some("notice.work_revision_attachments_unsupported")
        );
        assert_eq!(super::visible_prompt(p, cx), "A");
        assert_eq!(tray_len(p, cx), 1);
    });
    draw_settled(vcx);
    assert!(
        visible_retry_button(&panel, vcx).is_none(),
        "retry button must be withdrawn once an attachment is added"
    );

    // 3. Direct send_prompt with text+attachment rejects & keeps draft.
    panel.update(vcx, |p, cx| p.emit_notice(None, cx));
    panel.update(vcx, StudioPanel::send_prompt);
    assert_eq!(calls.lock().unwrap().len(), 1);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(
            p.notice,
            Some("notice.work_revision_attachments_unsupported")
        );
        assert_eq!(super::visible_prompt(p, cx), "A");
        assert_eq!(tray_len(p, cx), 1);
    });

    // 4. Remove attachment WITHOUT editing text "A" -> succeeds with a fresh
    // req_id solely because add -> remove attachment advanced the draft epoch.
    let att_id = vcx.read_entity(&panel, |p, cx| {
        p.composer.read(cx).host().attachment_tray().items()[0]
            .id
            .clone()
    });
    panel.update(vcx, |p, cx| {
        p.composer.update(cx, |composer, cx| {
            assert!(composer.host_mut().attachment_tray_mut().remove(&att_id));
            cx.notify();
        });
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    {
        let g = calls.lock().unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(g[1].body, "A");
        assert_ne!(
            g[1].req_id, req1,
            "adding and removing an attachment without text edits must mint a new req_id"
        );
    }
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-after-remove")));
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "");

    // Successful revision consumes its explicit target. The visible stage
    // alone cannot authorize another send.
    panel.update(vcx, |p, cx| {
        assert!(p.revision_target.is_none());
        p.send_prompt(cx);
        assert_eq!(p.notice, Some("notice.work_action_blocked"));
        p.begin_work_revision("r-rev", "w-ok", "可修订分析工单".into(), cx);
        assert!(p.revision_target.is_some());
    });
    // 5. A newly requested revision still rejects attachment-only sends.
    attach_local_file_in_test(&panel, vcx, &attach);
    panel.update(vcx, |p, cx| p.emit_notice(None, cx));
    panel.update(vcx, StudioPanel::send_prompt);
    assert_eq!(calls.lock().unwrap().len(), 2);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(
            p.notice,
            Some("notice.work_revision_attachments_unsupported")
        );
        assert_eq!(tray_len(p, cx), 1);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r4_inflight_attachment_survives_member_switch_background_accept_and_revisit(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r4-bg-switch-attachment");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "工单一".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    // 1. Submit "A" on w-ok, add next.txt while in flight, immediately switch to w-ok-2.
    type_in_prompt(&panel, vcx, "A");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let attach = root.join("next.txt");
    std::fs::write(&attach, "attachment body").unwrap();
    attach_local_file_in_test(&panel, vcx, &attach);
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok-2",
            "工单二".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "");

    // 2. Old request on w-ok settles Accepted in background while w-ok-2 tray is empty.
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-bg-1")));
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, _| {
        assert!(matches!(
            p.work_stage.revisions.phase("r-rev", "w-ok"),
            Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
        ));
    });
    let (reloaded, _) = flowy_composer::ComposerDraftStore::load(&root);
    let w1_key = crate::work_stage::work_draft_key("r-rev", "w-ok");
    let w1_snap = reloaded
        .chat_draft_for(&w1_key)
        .expect("w-ok draft with newly added attachment must remain on disk");
    assert_eq!(w1_snap.text, "A");
    assert_eq!(w1_snap.attachments.len(), 1);

    // 3. Revisit w-ok -> both "A" and next.txt restore intact.
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "工单一".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);

    // 4. Reverse cross-view isolation: submit unedited "B" on w-ok-2, switch back
    // to w-ok (which still holds next.txt), then accept w-ok-2 in background.
    // w-ok keeps next.txt; revisiting w-ok-2 clears w-ok-2 cleanly without leak.
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok-2",
            "工单二".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "B");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 2);
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "工单一".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok-2", "rcpt-bg-2")));
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);

    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok-2",
            "工单二".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "");
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);

    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "工单一".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);

    // 5. Foreground acceptance with in-flight attachment also keeps draft persisted on disk.
    panel.update(vcx, |panel, cx| {
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok-2",
            "工单二".into(),
            cx,
        ));
    });
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "C");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    attach_local_file_in_test(&panel, vcx, &attach);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok-2", "rcpt-fg-1")));
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "C");
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    let (reloaded_fg, _) = flowy_composer::ComposerDraftStore::load(&root);
    let w2_key = crate::work_stage::work_draft_key("r-rev", "w-ok-2");
    let w2_snap = reloaded_fg.chat_draft_for(&w2_key).expect(
        "foreground-protected attachment draft must be flushed to disk",
    );
    assert_eq!(w2_snap.text, "C");
    assert_eq!(w2_snap.attachments.len(), 1);

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r4_router_plain_send_with_attachment_is_not_blocked(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r4-router-plain-attach");
    seed_nv_and_revisable_works(&root);
    let store_root = root.clone();
    let (panel, vcx) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut p = StudioPanel::new(
            crate::test_support::test_studio_config(store_root),
            ui,
            window,
            cx,
        );
        p.cloud_ready = true;
        p
    });
    vcx.simulate_resize(size(px(1240.), px(820.)));
    wait_ready(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(!panel.is_work_stage_active());
        assert!(panel.revision_target.is_none());
    });
    draw_settled(vcx);

    let attach = root.join("router-note.txt");
    std::fs::write(&attach, "router attachment").unwrap();
    type_in_prompt(&panel, vcx, "请查看总管附件");
    attach_local_file_in_test(&panel, vcx, &attach);
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.compiled_draft_submission(cx).attachments.len(), 1);
    });

    panel.update(vcx, StudioPanel::send_prompt);
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(5));
    loop {
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let done = vcx.read_entity(&panel, |p, _| !p.submission_pending);
        if done || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    vcx.read_entity(&panel, |p, cx| {
        assert!(
            !p.submission_pending,
            "Router submission must finish before timeout"
        );
        assert_eq!(
            p.notice, None,
            "plain Router send with attachment must not emit a notice"
        );
        assert_eq!(
            super::visible_prompt(p, cx),
            "",
            "Router send must commit and clear its prompt"
        );
        assert_eq!(
            tray_len(p, cx),
            0,
            "Router send must commit and clear its attachment tray"
        );
        let rows = p.agent.chat_history().rows;
        assert!(
            rows.iter().any(|row| matches!(
                row,
                flowy_agent::ChatLine::User {
                    text,
                    submission: Some(sub),
                    ..
                } if text == "请查看总管附件"
                    && sub.attachments.len() == 1
                    && sub.attachments[0].display_name == "router-note.txt"
            )),
            "committed Router history must retain router-note.txt attachment: {rows:?}"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn codex_attachment_inflight(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("codex-new-attachment");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let attach_path = root.join("next.txt");
    std::fs::write(&attach_path, "attachment body").unwrap();
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, cx| {
                composer.insert_local_files(
                    vec![attach_path.clone()],
                    window,
                    cx,
                );
            });
        });
    });
    draw_settled(vcx);
    let tray = |p: &StudioPanel, cx: &gpui::App| {
        p.composer.read(cx).host().attachment_tray().items().len()
    };
    assert_eq!(vcx.read_entity(&panel, tray), 1);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-attach")));
    draw_settled(vcx);
    let left = vcx.read_entity(&panel, tray);
    println!(
        "trial: dispatched A, then added next.txt; before=1, after acceptance={left}"
    );
    assert_eq!(
        left, 1,
        "A's callback must not remove an attachment added AFTER dispatch"
    );
}
#[gpui::test]
fn codex_attachment_before_submit(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("codex-existing-attachment");
    seed_nv_and_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, _senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");
    let attach_path = root.join("next.txt");
    std::fs::write(&attach_path, "attachment body").unwrap();
    vcx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.composer.update(cx, |composer, cx| {
                composer.insert_local_files(
                    vec![attach_path.clone()],
                    window,
                    cx,
                );
            });
        });
    });
    draw_settled(vcx);
    let tray = |p: &StudioPanel, cx: &gpui::App| {
        p.composer.read(cx).host().attachment_tray().items().len()
    };
    assert_eq!(vcx.read_entity(&panel, tray), 1);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "A");

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let lock = calls.lock().unwrap();
    println!(
        "text only revision with existing file: requests={}, first body={:?}",
        lock.len(),
        lock.first().map(|r| &r.body)
    );
    assert!(
        lock.is_empty(),
        "text-only revision must not silently omit supplied attachments"
    );
    drop(lock);
}

#[gpui::test]
fn r5_queued_attachments_preserved_across_all_same_update_switches(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r5-all-same-update-switch");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (_calls, senders) = install_revision_recorder(&panel, vcx);

    let other_root = panel.update(vcx, |p, cx| {
        let other = p.agent.create_router_session().expect("create other root");
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        other
    });
    draw_settled(vcx);

    let w1_key = crate::work_stage::work_draft_key("r-rev", "w-ok");
    let make_file = |name: &str| {
        let p = root.join(name);
        std::fs::write(&p, name).unwrap();
        p
    };
    let receipt = flowy_agent::AcceptanceQueue::new(root.clone())
        .accept_strict("r-rev", "queued", None, 1_760_000_000_000)
        .expect("seed receipt");

    // 1. Return to Router in the same panel.update.
    let f1 = make_file("f1.txt");
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(f1.clone(), cx);
        assert!(p.has_queued_attachment_inputs());
        p.return_to_router_stage(cx);
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    assert_eq!(
        flowy_composer::ComposerDraftStore::load(&root)
            .0
            .chat_draft_for(&w1_key)
            .map(|s| s.attachments.len()),
        Some(1)
    );

    // 2. Switch root in the same panel.update.
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    let f2 = make_file("f2.txt");
    panel.update(vcx, |p, cx| {
        p.attach_staged_file(
            flowy_agent::AttachmentReference {
                path: f2.clone(),
                mime: "text/plain".into(),
                display_name: "f2.txt".into(),
                byte_len: 6,
                staged: false,
            },
            cx,
        );
        assert!(p.has_queued_attachment_inputs());
        p.open_session(&other_root, cx);
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    assert_eq!(
        flowy_composer::ComposerDraftStore::load(&root)
            .0
            .chat_draft_for(&w1_key)
            .map(|s| s.attachments.len()),
        Some(2)
    );

    // 3. new_task in the same panel.update.
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    let f3 = make_file("f3.txt");
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(f3.clone(), cx);
        p.new_task(cx);
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    assert_eq!(
        flowy_composer::ComposerDraftStore::load(&root)
            .0
            .chat_draft_for(&w1_key)
            .map(|s| s.attachments.len()),
        Some(3)
    );

    // 4. ReadOnlyReceipt in the same panel.update.
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    let f4 = make_file("f4.txt");
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(f4.clone(), cx);
        p.open_receipt_in_main_stage(receipt, cx);
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    assert_eq!(
        flowy_composer::ComposerDraftStore::load(&root)
            .0
            .chat_draft_for(&w1_key)
            .map(|s| s.attachments.len()),
        Some(4)
    );

    // 5. Failed navigation stays on W1 and keeps queued attachment once (no duplicate).
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    let f5 = make_file("f5.txt");
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(f5.clone(), cx);
        p.open_session("missing-root-xyz", cx);
        assert_eq!(p.active_work_stage_ids(), Some(("r-rev", "w-ok")));
        assert_eq!(tray_len(p, cx), 5);
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 5);

    // 6. Workspace-bound non-image file queued in same update as W2 -> W1 switch
    // preserves inline @spec.md token and protects W2 from stale acceptance.
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let spec = ws.join("spec.md");
    std::fs::write(&spec, "# spec").unwrap();
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
        p.apply_draft_workspace(Some(ws.clone()));
    });
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "中文");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(spec.clone(), cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    // Destination W1 must not inherit W2's queued inline token.
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens(), []);
        assert_eq!(tray_len(p, cx), 5);
    });
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok-2", "rcpt-ws")));
    draw_settled(vcx);
    let w2_key = crate::work_stage::work_draft_key("r-rev", "w-ok-2");
    let (store_ws, _) = flowy_composer::ComposerDraftStore::load(&root);
    let w2_snap = store_ws
        .chat_draft_for(&w2_key)
        .expect("w-ok-2 draft with workspace @spec.md token must survive");
    assert_eq!(w2_snap.text, "中文 @spec.md ");
    assert_eq!(w2_snap.tokens.len(), 1);
    assert!(w2_snap.tokens[0].metadata.is_some());
    assert_eq!(w2_snap.attachments, Vec::new());
    let spec_tok_id = w2_snap.tokens[0].token_id.clone();

    // Revisiting W2 restores the inline pill and catalog metadata; failed nav
    // with another queued workspace file (plus a missing path) adds once only.
    let spec2 = ws.join("spec2.md");
    std::fs::write(&spec2, "# spec2").unwrap();
    let missing_file = root.join("does-not-exist.txt");
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens().len(), 1);
        assert!(
            p.composer
                .read(cx)
                .host()
                .token_catalog()
                .get(&spec_tok_id)
                .is_some()
        );
    });
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(spec2.clone(), cx);
        p.insert_local_file_and_focus(missing_file.clone(), cx);
        p.open_session("missing-root-xyz", cx);
        assert_eq!(p.active_work_stage_ids(), Some(("r-rev", "w-ok-2")));
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens().len(), 2);
        assert_eq!(tray_len(p, cx), 0);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r5_background_accept_preserves_active_tokens_and_allows_later_edit_and_duplicate(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("r5-bg-accept-token-and-later");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    type_in_prompt(&panel, vcx, "A");
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    let req1 = calls.lock().unwrap()[0].req_id.clone();

    let path = root.join("keep.txt");
    std::fs::write(&path, "keep").unwrap();
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    attach_local_file_in_test(&panel, vcx, &path);
    panel.update(vcx, |p, cx| {
        p.composer.update(cx, |composer, _| {
            composer.host_mut().register_token_entries(vec![(
                "tok:keep".into(),
                flowy_composer::ComposerTokenMetadata {
                    kind: flowy_composer::context_chips::ContextChipKind::WorkspaceFile,
                    display_label: "keep.md".into(),
                    canonical_text: "@keep.md".into(),
                    skill: None,
                    reference: None,
                    attachment: None,
                },
            )]);
        });
        let tok = flowy_ui::InlineToken::new("tok:keep", "@keep.md")
            .with_label("keep.md");
        let content = flowy_ui::InputContent::new("B @keep.md ")
            .with_token(2..10, tok)
            .expect("valid token span");
        p.set_prompt_content(content, cx);
    });
    draw_settled(vcx);
    panel.update(vcx, StudioPanel::stash_active_view_draft);

    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-r5-1")));
    draw_settled(vcx);

    let w1_key = crate::work_stage::work_draft_key("r-rev", "w-ok");
    let w2_key = crate::work_stage::work_draft_key("r-rev", "w-ok-2");
    let (store, _) = flowy_composer::ComposerDraftStore::load(&root);
    assert!(store.chat_draft_for(&w1_key).is_none());
    let w2_snap = store.chat_draft_for(&w2_key).expect("w-ok-2 must persist");
    assert_eq!(w2_snap.attachments.len(), 1);
    assert_eq!(w2_snap.tokens.len(), 1);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(tray_len(p, cx), 1);
        assert!(
            p.composer
                .read(cx)
                .host()
                .token_catalog()
                .get("tok:keep")
                .is_some()
        );
        assert_eq!(p.prompt.read(cx).tokens().len(), 1);
    });

    // Duplicate acceptance callback is ignored without touching W2.
    panel.update(vcx, |p, cx| {
        p.settle_work_revision_outcome(
            "r-rev",
            "w-ok",
            1,
            &req1,
            Ok(ok_dispatch("w-ok", "rcpt-r5-1")),
            cx,
        );
    });
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);

    // Later edit of W1 persists cleanly again.
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, super::visible_prompt), "");
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    type_in_prompt(&panel, vcx, "A-later");
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    let (store2, _) = flowy_composer::ComposerDraftStore::load(&root);
    assert_eq!(
        store2.chat_draft_for(&w1_key).map(|s| s.text.as_str()),
        Some("A-later")
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn r5_secondary_transitions_clear_pending_composer_inputs(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("r5-secondary-clear");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);

    let other_root = panel.update(vcx, |p, cx| {
        let other = p.agent.create_router_session().expect("create other root");
        p.open_session(&other, cx);
        let output_dir = root
            .join("sessions")
            .join("workspaces")
            .join(&other)
            .join("outputs/r5-clear-test");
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
        p.confirm_override_for_session(
            &other,
            &report.id,
            "outputs/r5-clear-test/deck.pptx",
            cx,
        );
        other
    });
    vcx.run_until_parked();
    draw_settled(vcx);
    let artifact_id = vcx.read_entity(&panel, |p, _| {
        p.agent
            .chat_history()
            .rows
            .iter()
            .find_map(|line| match line {
                flowy_agent::ChatLine::Artifact { artifact_id } => {
                    Some(artifact_id.clone())
                }
                _ => None,
            })
            .expect("override delivery appends artifact card")
    });

    let receipt = flowy_agent::AcceptanceQueue::new(root.clone())
        .accept_strict("r-rev", "queued", None, 1_760_000_000_001)
        .expect("seed receipt");
    let leak_file = root.join("leak.txt");
    std::fs::write(&leak_file, "leak").unwrap();

    // 1. open_artifact_source (root switch from W1 with queued DeliverableRef).
    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        p.insert_deliverable_reference(
            artifact_id.clone(),
            "deck.pptx".into(),
            cx,
        );
        assert_eq!(
            p.open_artifact_source(&other_root, &artifact_id, cx),
            Ok(())
        );
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens(), []);
        assert_eq!(tray_len(p, cx), 0);
    });

    // 2. open_artifact_source (root switch from ReadOnlyReceipt with queued LocalFiles).
    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        p.open_receipt_in_main_stage(receipt, cx);
        p.insert_local_file_and_focus(leak_file.clone(), cx);
        assert_eq!(
            p.open_artifact_source(&other_root, &artifact_id, cx),
            Ok(())
        );
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);

    // 3. show_selected_artifact (!same_root with queued DeliverableRef + LocalFiles).
    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        p.agent
            .select_session(&other_root)
            .expect("select other root");
        p.insert_deliverable_reference(
            artifact_id.clone(),
            "deck.pptx".into(),
            cx,
        );
        p.insert_local_file_and_focus(leak_file.clone(), cx);
        assert_eq!(p.show_selected_artifact(&artifact_id, cx), Ok(()));
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens(), []);
        assert_eq!(tray_len(p, cx), 0);
    });

    // 4. refresh_sessions_after_delete (stale_work_stage == true).
    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        p.agent
            .select_session(&other_root)
            .expect("select other root");
        p.insert_deliverable_reference(
            artifact_id.clone(),
            "deck.pptx".into(),
            cx,
        );
        p.insert_local_file_and_focus(leak_file.clone(), cx);
        p.refresh_sessions_after_delete(cx);
        assert!(!p.work_stage.is_active());
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens(), []);
        assert_eq!(tray_len(p, cx), 0);
    });

    // 5. reset_session (sign-out / all-archived reset).
    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W1".into(), cx));
        p.insert_deliverable_reference(artifact_id, "deck.pptx".into(), cx);
        p.insert_local_file_and_focus(leak_file, cx);
        p.reset_session(cx);
        assert_eq!(p.surface, StudioSurface::Home);
        assert!(p.pending_composer_inputs.is_empty());
    });
    draw_settled(vcx);
    vcx.read_entity(&panel, |p, cx| {
        assert_eq!(p.prompt.read(cx).tokens(), []);
        assert_eq!(tray_len(p, cx), 0);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn independent_r4_background_disk(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("r4-probe-background_disk");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");

    let path = root.join("pending.txt");
    std::fs::write(&path, "attachment body").unwrap();
    let key = crate::work_stage::work_draft_key("r-rev", "w-ok");

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    attach_local_file_in_test(&panel, vcx, &path);
    draw_settled(vcx);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-x")));
    draw_settled(vcx);
    assert!(vcx.read_entity(&panel, |p, _| matches!(
        p.work_stage.revisions.phase("r-rev", "w-ok"),
        Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
    )));

    let (store, _) = flowy_composer::ComposerDraftStore::load(&root);
    let snap = store.chat_draft_for(&key);
    println!("disk={:?}", snap.map(|s| (&s.text, s.attachments.len())));

    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    assert!(snap.is_none(), "accepted Work draft survives in file");
}
#[gpui::test]
fn independent_r4_one_update_files(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("r4-probe-one_update_files");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");

    let path = root.join("pending.txt");
    std::fs::write(&path, "attachment body").unwrap();
    let key = crate::work_stage::work_draft_key("r-rev", "w-ok");

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    panel.update(vcx, |p, cx| {
        p.insert_local_file_and_focus(path.clone(), cx);
        assert!(p.has_queued_attachment_inputs());
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-x")));
    draw_settled(vcx);
    assert!(vcx.read_entity(&panel, |p, _| matches!(
        p.work_stage.revisions.phase("r-rev", "w-ok"),
        Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
    )));

    let (store, _) = flowy_composer::ComposerDraftStore::load(&root);
    let snap = store.chat_draft_for(&key);
    println!("disk={:?}", snap.map(|s| (&s.text, s.attachments.len())));

    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W".into(), cx));
    });
    draw_settled(vcx);

    println!(
        "same update revisit={:?} tray={}",
        vcx.read_entity(&panel, super::visible_prompt),
        vcx.read_entity(&panel, tray_len)
    );
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    assert_eq!(snap.unwrap().attachments.len(), 1);
}
#[gpui::test]
fn independent_r4_one_update_asset(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("r4-probe-one_update_asset");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");

    let path = root.join("pending.txt");
    std::fs::write(&path, "attachment body").unwrap();
    let file = flowy_agent::AttachmentReference {
        path,
        display_name: "pending.txt".into(),
        mime: "text/plain".into(),
        byte_len: 15,
        staged: false,
    };
    let key = crate::work_stage::work_draft_key("r-rev", "w-ok");

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    panel.update(vcx, |p, cx| {
        p.attach_staged_file(file.clone(), cx);
        assert!(p.has_queued_attachment_inputs());
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-x")));
    draw_settled(vcx);
    assert!(vcx.read_entity(&panel, |p, _| matches!(
        p.work_stage.revisions.phase("r-rev", "w-ok"),
        Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
    )));

    let (store, _) = flowy_composer::ComposerDraftStore::load(&root);
    let snap = store.chat_draft_for(&key);
    println!("disk={:?}", snap.map(|s| (&s.text, s.attachments.len())));

    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W".into(), cx));
    });
    draw_settled(vcx);

    println!(
        "same update revisit={:?} tray={}",
        vcx.read_entity(&panel, super::visible_prompt),
        vcx.read_entity(&panel, tray_len)
    );
    assert_eq!(vcx.read_entity(&panel, tray_len), 1);
    assert_eq!(snap.unwrap().attachments.len(), 1);
}
#[gpui::test]
fn independent_r4_background_reload(cx: &mut TestAppContext) {
    let root =
        crate::test_support::temp_test_path("r4-probe-background_reload");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");

    let path = root.join("pending.txt");
    std::fs::write(&path, "attachment body").unwrap();

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    panel.update(vcx, |p, cx| {
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    attach_local_file_in_test(&panel, vcx, &path);
    draw_settled(vcx);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-x")));
    draw_settled(vcx);
    assert!(vcx.read_entity(&panel, |p, _| matches!(
        p.work_stage.revisions.phase("r-rev", "w-ok"),
        Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
    )));

    panel.update(vcx, StudioPanel::stash_active_view_draft);
    let fresh = crate::test_support::temp_test_path("r4-reload");
    seed_two_revisable_works(&fresh);
    std::fs::copy(
        root.join("composer_drafts.json"),
        fresh.join("composer_drafts.json"),
    )
    .unwrap();
    let (new_panel, v2) = cx.add_window_view(move |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(fresh),
            ui,
            window,
            cx,
        )
    });
    v2.simulate_resize(size(px(1240.), px(820.)));
    wait_ready(&new_panel, v2);
    new_panel.update(v2, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W".into(), cx));
    });
    draw_settled(v2);
    let txt = v2.read_entity(&new_panel, super::visible_prompt);
    println!("fresh panel text after disk reload={txt:?}");
    assert_eq!(
        txt, "",
        "accepted text should not return as an unsent draft"
    );
}

#[gpui::test]
fn verify_r5_staged_mix(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("r5-mixed");
    seed_two_revisable_works(&root);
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
    wait_ready(&panel, vcx);
    let (calls, senders) = install_revision_recorder(&panel, vcx);

    panel.update(vcx, |panel, cx| {
        panel.open_session("r-rev", cx);
        assert!(panel.open_work_in_main_stage(
            "r-rev",
            "w-ok",
            "可修订分析工单".into(),
            cx,
        ));
    });
    draw_settled(vcx);

    type_in_prompt(&panel, vcx, "A");

    let (path, byte_len) = flowy_composer::stage_composer_image_bytes(
        &root,
        &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0,
            0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73,
            68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5, 1, 1, 39, 24, 227,
            102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ],
        "png",
    )
    .unwrap();
    let outside = root.join("other.txt");
    std::fs::write(&outside, "note").unwrap();
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let spec = ws.join("资料.md");
    std::fs::write(&spec, "hello").unwrap();
    let file = flowy_agent::AttachmentReference {
        path: path.clone(),
        display_name: "test.png".into(),
        mime: "image/png".into(),
        byte_len,
        staged: true,
    };
    let key = crate::work_stage::work_draft_key("r-rev", "w-ok");

    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    panel.update(vcx, |p, cx| {
        p.apply_draft_workspace(Some(ws));
        p.attach_staged_file(file.clone(), cx);
        p.insert_local_file_and_focus(spec, cx);
        p.insert_local_file_and_focus(outside, cx);
        p.attach_staged_file(file, cx);
        assert!(p.has_queued_attachment_inputs());
        assert!(p.open_work_in_main_stage("r-rev", "w-ok-2", "W2".into(), cx));
    });
    draw_settled(vcx);
    assert_eq!(vcx.read_entity(&panel, tray_len), 0);
    senders
        .lock()
        .unwrap()
        .remove(0)
        .resolve(Ok(ok_dispatch("w-ok", "rcpt-x")));
    draw_settled(vcx);
    assert!(vcx.read_entity(&panel, |p, _| matches!(
        p.work_stage.revisions.phase("r-rev", "w-ok"),
        Some(crate::work_stage::WorkRevisionPhase::Accepted { .. })
    )));

    let (store, _) = flowy_composer::ComposerDraftStore::load(&root);
    let snap = store.chat_draft_for(&key);
    println!("disk={:?}", snap.map(|s| (&s.text, s.attachments.len())));

    panel.update(vcx, |p, cx| {
        p.open_session("r-rev", cx);
        assert!(p.open_work_in_main_stage("r-rev", "w-ok", "W".into(), cx));
    });
    draw_settled(vcx);

    println!(
        "same update revisit={:?} tray={}",
        vcx.read_entity(&panel, super::visible_prompt),
        vcx.read_entity(&panel, tray_len)
    );

    let draft = snap.unwrap();
    assert_eq!(draft.text, "A @资料.md ");
    assert_eq!(draft.tokens.len(), 1);
    assert_eq!(draft.attachments.len(), 2);
    assert_eq!(draft.attachments.iter().filter(|a| a.staged).count(), 1);
    assert_eq!(vcx.read_entity(&panel, tray_len), 2);
    vcx.read_entity(&panel, |p, cx| {
        let sub = p.compiled_draft_submission(cx);
        assert_eq!(sub.references.len(), 1);
        assert_eq!(sub.attachments.len(), 2);
        assert!(
            sub.attachments
                .iter()
                .any(|a| a.staged && a.byte_len == byte_len)
        );
    });
    panel.update(vcx, StudioPanel::send_prompt);
    draw_settled(vcx);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(vcx.read_entity(&panel, tray_len), 2);
    assert!(flowy_core::fs::is_file(&path));

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
