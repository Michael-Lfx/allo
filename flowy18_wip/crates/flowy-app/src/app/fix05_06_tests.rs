use super::*;
use crate::app::shell::quick_search::{SearchScope, SearchTarget};
use crate::app::test_support::{
    open_sized_app, settle_frames, test_root, wait_for_background_worker,
};
use flowy_agent::{ChatHistoryAnchor, ChatHistoryRowKind, SearchStatsSnapshot};
use flowy_library::{ArtifactAvailability, Category, LibraryItem};
use gpui::{Modifiers, TestAppContext, px};
use gpui_kit::test::TestQueryExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

fn pump_short_frames(vcx: &mut gpui::VisualTestContext, frames: usize) {
    for _ in 0..frames {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let _ = vcx.update(gpui::Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn wait_for_agent_ready(
    cx: &TestAppContext,
    vcx: &mut gpui::VisualTestContext,
    app: &gpui::Entity<FlowyApp>,
) {
    wait_for_background_worker(
        cx,
        std::time::Duration::from_secs(10),
        "agent boot ready",
        || {
            !app.read_with(vcx, |app, cx| {
                app.studio.read(cx).agent.is_initializing()
            })
        },
    );
    pump_short_frames(vcx, 6);
}

// Legacy history.json seeds the engine manifest but has no active UI index.
fn select_fixture_router(
    app: &gpui::Entity<FlowyApp>,
    vcx: &mut gpui::VisualTestContext,
) {
    app.update(vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-main", cx);
            assert_eq!(
                panel.agent.active_session_id().as_deref(),
                Some("r-main")
            );
        });
    });
    pump_short_frames(vcx, 2);
}

fn stats_delta(
    after: SearchStatsSnapshot,
    before: SearchStatsSnapshot,
) -> SearchStatsSnapshot {
    SearchStatsSnapshot {
        precise_calls: after.precise_calls.saturating_sub(before.precise_calls),
        session_calls: after.session_calls.saturating_sub(before.session_calls),
        deletion_plan_fs_checks: after
            .deletion_plan_fs_checks
            .saturating_sub(before.deletion_plan_fs_checks),
        workers_materialized: after
            .workers_materialized
            .saturating_sub(before.workers_materialized),
        lines_scanned: after.lines_scanned.saturating_sub(before.lines_scanned),
    }
}

fn build_worker_messages(
    prefix: &str,
    turns: usize,
    early_turn: usize,
    early_id: &str,
    target_turn: usize,
    target_id: &str,
    target_marker: &str,
) -> Vec<serde_json::Value> {
    let mut messages = Vec::with_capacity(turns * 2);
    for turn in 0..turns {
        let user_id = format!("{prefix}-u-{turn:02}");
        let asst_id = if turn == early_turn {
            early_id.to_owned()
        } else if turn == target_turn {
            target_id.to_owned()
        } else {
            format!("{prefix}-a-{turn:02}")
        };
        let asst_text = if turn == early_turn {
            format!(
                "AUDIT_TOKEN {target_marker} 第 {turn} 轮早期初核结论已生成，便于多条同词命中精确区分。"
            )
        } else if turn == target_turn {
            format!(
                "AUDIT_TOKEN {target_marker} 第 {turn} 轮最终复核结论已生成，请直接定位到这一条消息。"
            )
        } else {
            format!(
                "第 {turn} 轮常规背景核对输出：逐项比对报价明细、税率折算、科目归类与历史基线偏差，确认当前分段无异常并继续下一分段处理。"
            )
        };
        messages.push(serde_json::json!({
            "id": user_id,
            "role": "user",
            "content": [{"type": "text", "text": format!("请执行第 {turn} 轮分项核对并记录详细说明。")}],
            "source": {"kind": "user"}
        }));
        messages.push(serde_json::json!({
            "id": asst_id,
            "role": "assistant",
            "content": [{"type": "text", "text": asst_text}],
            "source": {"kind": "model", "provider": "mock", "model": "mock"}
        }));
    }
    messages
}

fn seed_duplicate_title_workers(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    let alpha_msgs = build_worker_messages(
        "alpha",
        24,
        3,
        "m-alpha-early",
        21,
        "m-alpha-deep",
        "alpha-only-marker",
    );
    let beta_msgs = build_worker_messages(
        "beta",
        24,
        3,
        "m-beta-early",
        21,
        "m-beta-deep",
        "beta-only-marker",
    );
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-main",
            "sessions": [
                {
                    "id": "r-main",
                    "title": "主对话总控",
                    "titled": true,
                    "updated_at": 1_700_000_001_000_u64,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "r-u-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "启动两个同名工单核对季度报价"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "r-a-1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "已拆分为两个后台工单并行处理。"}],
                            "source": {"kind": "model", "provider": "mock", "model": "mock"}
                        }
                    ]
                },
                {
                    "id": "w-alpha",
                    "title": "季度报价核对",
                    "titled": true,
                    "updated_at": 1_700_000_002_000_u64,
                    "role": "worker",
                    "root_session_id": "r-main",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": alpha_msgs
                },
                {
                    "id": "w-beta",
                    "title": "季度报价核对",
                    "titled": true,
                    "updated_at": 1_700_000_003_000_u64,
                    "role": "worker",
                    "root_session_id": "r-main",
                    "access_mode": "read_only",
                    "status": {"kind": "completed"},
                    "messages": beta_msgs
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

fn seed_many_workers(root: &std::path::Path, count: usize) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    let mut list = vec![serde_json::json!({
        "id": "r-main",
        "title": "主对话",
        "titled": true,
        "updated_at": 1_700_000_000_000_u64,
        "role": "router",
        "status": {"kind": "idle"},
        "messages": [
            {
                "id": "r-u-0",
                "role": "user",
                "content": [{"type": "text", "text": "汇总 AUDIT_TOKEN 主对话上下文"}],
                "source": {"kind": "user"}
            },
            {
                "id": "r-a-0",
                "role": "assistant",
                "content": [{"type": "text", "text": "主对话已收到。"}],
                "source": {"kind": "model", "provider": "mock", "model": "mock"}
            },
            {
                "id": "r-sys-internal",
                "role": "user",
                "content": [{"type": "text", "text": "[WorkEventBatch] AUDIT_TOKEN INTERNAL_SECRET_EVENT"}],
                "source": {"kind": "system-event", "event_kind": "work_event_batch"}
            }
        ]
    })];
    for idx in 0..count {
        let matched = idx < 4;
        let body = if matched {
            format!("AUDIT_TOKEN 命中工单 #{idx} 的核心验收明细")
        } else {
            format!("常规后台工单 #{idx} 的普通执行日志记录")
        };
        list.push(serde_json::json!({
            "id": format!("w-{idx:03}"),
            "title": if matched { format!("财务核对工单 {idx}") } else { format!("后台任务 {idx}") },
            "titled": true,
            "updated_at": 1_700_000_000_000_u64 + (idx as u64 + 1) * 1000,
            "role": "worker",
            "root_session_id": "r-main",
            "access_mode": "read_only",
            "status": {"kind": "completed"},
            "messages": [
                {
                    "id": format!("w-{idx:03}-u"),
                    "role": "user",
                    "content": [{"type": "text", "text": format!("执行任务 {idx}")}],
                    "source": {"kind": "user"}
                },
                {
                    "id": format!("w-{idx:03}-a"),
                    "role": "assistant",
                    "content": [{"type": "text", "text": body}],
                    "source": {"kind": "model", "provider": "mock", "model": "mock"}
                }
            ]
        }));
    }
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-main",
            "sessions": list
        })
        .to_string(),
    )
    .expect("write history.json");
}

fn seed_long_router_history(root: &std::path::Path, turns: usize) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    let mut messages = Vec::with_capacity(turns * 2);
    for turn in 0..turns {
        let user_text = if turn == 1 {
            "OLD_ROUTER_NEEDLE 第一阶段早期合同复核需求".to_owned()
        } else {
            format!("主对话第 {turn} 轮常规推进与阶段性确认")
        };
        messages.push(serde_json::json!({
            "id": format!("rt-u-{turn:02}"),
            "role": "user",
            "content": [{"type": "text", "text": user_text}],
            "source": {"kind": "user"}
        }));
        messages.push(serde_json::json!({
            "id": format!("rt-a-{turn:02}"),
            "role": "assistant",
            "content": [{"type": "text", "text": format!("主对话第 {turn} 轮回复：已记录并归档本阶段结果。")}],
            "source": {"kind": "model", "provider": "mock", "model": "mock"}
        }));
    }
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-long",
            "sessions": [
                {
                    "id": "r-long",
                    "title": "长对话主线",
                    "titled": true,
                    "updated_at": 1_700_000_010_000_u64,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": messages
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

fn seed_long_router_history_with_idless_window_top(
    root: &std::path::Path,
    turns: usize,
) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    let mut messages = Vec::with_capacity(turns * 2);
    for turn in 0..turns {
        let user_text = if turn == 1 {
            "OLD_ROUTER_NEEDLE 第一阶段早期合同复核需求".to_owned()
        } else {
            format!("主对话第 {turn} 轮常规推进与阶段性确认")
        };
        // Turn 6 is the first row of the 20-turn `Latest` window for 26
        // turns. An empty persisted ID projects to `message_id: Some("")`,
        // which `line_stable_key` treats as ID-less (anchor message_id None)
        // while still contributing a stable global turn index.
        let user_id = if turn == 6 {
            String::new()
        } else {
            format!("rt-u-{turn:02}")
        };
        messages.push(serde_json::json!({
            "id": user_id,
            "role": "user",
            "content": [{"type": "text", "text": user_text}],
            "source": {"kind": "user"}
        }));
        messages.push(serde_json::json!({
            "id": format!("rt-a-{turn:02}"),
            "role": "assistant",
            "content": [{"type": "text", "text": format!("主对话第 {turn} 轮回复：已记录并归档本阶段结果。")}],
            "source": {"kind": "model", "provider": "mock", "model": "mock"}
        }));
    }
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-long",
            "sessions": [
                {
                    "id": "r-long",
                    "title": "长对话主线",
                    "titled": true,
                    "updated_at": 1_700_000_010_000_u64,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": messages
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[gpui::test]
fn fix05_ctrlk_worker_message_click_and_confirm_scroll_and_highlight_exact_work(
    cx: &TestAppContext,
) {
    let root = test_root("fix05-worker-msg-jump");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    select_fixture_router(&app, &mut vcx);

    // 1. Open Ctrl+K, search shared keyword, verify duplicate-title Works are
    //    disambiguated, and click the `w-beta` message row via real UI click.
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    pump_short_frames(&mut vcx, 6);

    let beta_label = app.update(&mut vcx, |app, cx| {
        let rows = app.quick_search_results(cx);
        let work_titles: Vec<&str> = rows
            .iter()
            .filter(|r| matches!(r.target, SearchTarget::Work { .. }))
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(
            work_titles.len(),
            2,
            "both same-titled Works must remain distinct rows: {rows:?}"
        );
        assert_ne!(
            work_titles[0], work_titles[1],
            "same-titled Works must be disambiguated by short ID: {work_titles:?}"
        );
        let matched_ids: Vec<(&str, &str)> = rows
            .iter()
            .filter_map(|row| match &row.target {
                SearchTarget::Message {
                    work_id: Some(wid),
                    anchor: ChatHistoryAnchor::Message { id, .. },
                    ..
                } => Some((wid.as_str(), id.as_str())),
                _ => None,
            })
            .collect();
        for expected in [
            ("w-alpha", "m-alpha-early"),
            ("w-alpha", "m-alpha-deep"),
            ("w-beta", "m-beta-early"),
            ("w-beta", "m-beta-deep"),
        ] {
            assert!(
                matched_ids.contains(&expected),
                "Ctrl+K must surface multiple hits per same-named Worker; missing {expected:?} in {matched_ids:?}"
            );
        }
        rows.iter()
            .find(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        work_id: Some(wid),
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if wid == "w-beta" && id == "m-beta-deep"
                )
            })
            .expect("Ctrl+K must surface w-beta deep message row")
            .a11y_label
            .clone()
    });

    let beta_row_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&beta_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("w-beta search row must be painted and visible")
            .bounds()
    });
    vcx.simulate_click(beta_row_bounds.center(), Modifiers::none());
    pump_short_frames(&mut vcx, 8);

    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        assert_eq!(app.section, Section::Studio);
        let panel = app.studio.read(cx);
        assert_eq!(panel.inspected_session_id(cx), Some("w-beta"));
        assert!(!panel.is_work_stage_active());
    });
    let scroll_beta = vcx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench must render");
    let hl_beta = vcx.debug_bounds("inspector-message-anchor").expect(
        "FIX-05: target message row in w-beta must be visibly highlighted",
    );
    assert!(
        hl_beta.top() >= scroll_beta.top() - px(2.)
            && hl_beta.bottom() <= scroll_beta.bottom() + px(2.),
        "FIX-05: off-screen target message {hl_beta:?} must scroll inside viewport {scroll_beta:?}"
    );
    // 2. Re-open Ctrl+K, navigate via keyboard selection to `w-alpha` message,
    //    and confirm via keyboard (`confirm_quick_search`).
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    pump_short_frames(&mut vcx, 6);

    let alpha_idx = app.update(&mut vcx, |app, cx| {
        let rows = app.quick_search_results(cx);
        rows.iter()
            .position(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        work_id: Some(wid),
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if wid == "w-alpha" && id == "m-alpha-deep"
                )
            })
            .expect("w-alpha message index")
    });
    app.update(&mut vcx, |app, cx| {
        for _ in 0..alpha_idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx, 8);

    app.read_with(&vcx, |app, cx| {
        let panel = app.studio.read(cx);
        assert_eq!(panel.inspected_session_id(cx), Some("w-alpha"));
        assert!(!panel.is_work_stage_active());
    });
    let scroll_alpha = vcx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench must render for w-alpha");
    let hl_alpha = vcx.debug_bounds("inspector-message-anchor").expect(
        "FIX-05: keyboard confirm must highlight target message in w-alpha",
    );
    assert!(
        hl_alpha.top() >= scroll_alpha.top() - px(2.)
            && hl_alpha.bottom() <= scroll_alpha.bottom() + px(2.),
        "FIX-05: keyboard-confirmed target {hl_alpha:?} must scroll inside viewport {scroll_alpha:?}"
    );

    // 3. Re-jump within the SAME Work (`w-alpha`) to its earlier non-latest
    //    `AUDIT_TOKEN` hit (`m-alpha-early`) and verify scroll & highlight move
    //    to that exact earlier message inside the viewport.
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "w-alpha",
                Some("r-main"),
                Some("w-alpha"),
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "m-alpha-early".to_owned(),
                },
                None,
                cx,
            )
        });
        assert!(
            res.is_ok(),
            "re-jump inside same Work to earlier hit must succeed: {res:?}"
        );
    });
    pump_short_frames(&mut vcx, 8);
    let scroll_top = vcx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench after re-jump");
    let hl_top = vcx
        .debug_bounds("inspector-message-anchor")
        .expect("re-jump to earlier hit m-alpha-early must highlight target");
    assert!(
        hl_top.top() >= scroll_top.top() - px(2.)
            && hl_top.bottom() <= scroll_top.bottom() + px(2.),
        "re-jump target {hl_top:?} must be inside viewport {scroll_top:?}"
    );

    // 4. Restart/reopen roundtrip on the same persisted root: Ctrl+K still
    //    locates, scrolls, and highlights `w-beta`'s deep message cleanly.
    //    Close the first GPUI window cleanly so its AgentHandle releases the
    //    single-host execution lock before the restarted window boots.
    drop(app);
    vcx.update(|window, _cx| window.remove_window());
    vcx.run_until_parked();
    let (reopened, mut vcx2) = open_sized_app(cx, &root, 1280., 720.);
    reopened.update(&mut vcx2, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx2, &reopened);
    reopened.read_with(&vcx2, |app, cx| {
        assert_eq!(
            app.studio.read(cx).agent.active_session_id().as_deref(),
            Some("r-main"),
            "explicitly selected root must survive restart"
        );
    });
    reopened.update(&mut vcx2, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "beta-only-marker", cx);
    });
    pump_short_frames(&mut vcx2, 6);
    let beta_deep_idx = reopened.update(&mut vcx2, |app, cx| {
        app.quick_search_results(cx)
            .iter()
            .position(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        work_id: Some(wid),
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if wid == "w-beta" && id == "m-beta-deep"
                )
            })
            .expect("reopened app must find w-beta deep hit")
    });
    reopened.update(&mut vcx2, |app, cx| {
        for _ in 0..beta_deep_idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx2, 8);
    reopened.read_with(&vcx2, |app, cx| {
        assert_eq!(
            app.studio.read(cx).inspected_session_id(cx),
            Some("w-beta"),
            "restart roundtrip must still jump into w-beta"
        );
    });
    assert!(
        vcx2.debug_bounds("inspector-message-anchor").is_some(),
        "restart roundtrip must highlight w-beta target message"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix05_deleted_or_missing_targets_show_notice_without_corrupting_draft_target_or_drawer(
    cx: &TestAppContext,
) {
    let root = test_root("fix05-deleted-protection");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-alpha",
                "季度报价核对".to_owned(),
                cx,
            ));
            panel.fill_prompt("Work A 珍贵未发草稿", cx);
            panel.open_workbench_drawer(cx);
        });
    });
    pump_short_frames(&mut vcx, 6);

    // 1. Deleted/nonexistent message ID inside an existing Worker.
    app.update(&mut vcx, |app, cx| {
        app.activate_quick_search_target(
            SearchTarget::Message {
                session_id: "w-beta".to_owned(),
                root_session_id: "r-main".to_owned(),
                work_id: Some("w-beta".to_owned()),
                anchor: ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "deleted-msg-404".to_owned(),
                },
                fold_boundary_id: None,
                title: "季度报价核对".to_owned(),
            },
            cx,
        );
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.notice, Some("notice.quote_target_missing"));
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.active_work_stage_ids(),
            Some(("r-main", "w-alpha")),
            "missing message must NOT switch away from active Work A"
        );
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Work A 珍贵未发草稿",
            "missing message must NOT corrupt active Work A draft"
        );
        assert!(
            panel.is_drawer_open(cx),
            "missing message must NOT close or corrupt active drawer"
        );
    });

    // 2. Mismatched cross-root / deleted Work target while on Section::Library.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Library, cx);
        app.notice = None;
        app.activate_quick_search_target(
            SearchTarget::Message {
                session_id: "w-deleted-999".to_owned(),
                root_session_id: "r-main".to_owned(),
                work_id: Some("w-deleted-999".to_owned()),
                anchor: ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "any-msg".to_owned(),
                },
                fold_boundary_id: None,
                title: "已删除工单".to_owned(),
            },
            cx,
        );
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert!(
            matches!(
                app.notice,
                Some(
                    "notice.quote_target_missing"
                        | "library.source.unavailable"
                )
            ),
            "deleted Work target must emit a clear user notice, got {:?}",
            app.notice
        );
        assert_eq!(
            app.section,
            Section::Library,
            "failed jump must NOT kick user out of current Library section"
        );
        assert_eq!(
            app.studio.read(cx).active_work_stage_ids(),
            Some(("r-main", "w-alpha")),
            "failed jump must preserve background Work A target"
        );
        assert_eq!(
            app.studio.read(cx).compiled_draft_submission(cx).text,
            "Work A 珍贵未发草稿"
        );
    });

    // 3. Deleted Router message target must also fail cleanly without state corruption.
    app.update(&mut vcx, |app, cx| {
        app.notice = None;
        app.activate_quick_search_target(
            SearchTarget::Message {
                session_id: "r-main".to_owned(),
                root_session_id: "r-main".to_owned(),
                work_id: None,
                anchor: ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::User),
                    id: "missing-router-msg".to_owned(),
                },
                fold_boundary_id: None,
                title: "主对话总控".to_owned(),
            },
            cx,
        );
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.notice, Some("notice.quote_target_missing"));
        assert_eq!(app.section, Section::Library);
        assert_eq!(
            app.studio.read(cx).active_work_stage_ids(),
            Some(("r-main", "w-alpha"))
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_streaming_deltas_do_not_starve_ctrlk_search_or_commit(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-stream-starvation");
    seed_many_workers(&root, 24);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    select_fixture_router(&app, &mut vcx);
    let agent =
        app.read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());
    let stream_active = Arc::new(AtomicBool::new(true));
    let active_bg = Arc::clone(&stream_active);
    let agent_bg = agent.clone();
    let rev_before = agent.search_revision();
    agent.reset_search_stats();

    app.update(&mut vcx, |app, cx| {
        app.quick_search.async_search_barrier = Some(Arc::new(move |q, _| {
            if q == "AUDIT_TOKEN" && active_bg.load(Ordering::Acquire) {
                // High-frequency streaming burst while the background search
                // is in flight (same path as UiObserver text/reasoning/telemetry).
                for _ in 0..40 {
                    agent_bg.simulate_stream_delta_for_test("r-main");
                }
            }
        }));
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    pump_short_frames(&mut vcx, 8);

    let (rows, stats, rev_after) = app.read_with(&vcx, |app, _| {
        (
            app.quick_search.cached_rows.clone(),
            agent.search_stats(),
            agent.search_revision(),
        )
    });
    assert_eq!(
        rev_after, rev_before,
        "streaming deltas alone must not bump search_revision"
    );
    assert!(
        (1..=3).contains(&stats.precise_calls),
        "streaming must not spin search_precise: {stats:?}"
    );
    let hit_idx = rows
        .iter()
        .position(|row| {
            matches!(
                &row.target,
                SearchTarget::Message {
                    work_id: Some(wid),
                    anchor: ChatHistoryAnchor::Message { id, .. },
                    ..
                } if wid == "w-000" && id == "w-000-a"
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "search results must commit promptly despite streaming: {rows:?}"
            )
        });
    app.update(&mut vcx, |app, cx| {
        app.quick_search.selected = 0;
        for _ in 0..hit_idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx, 8);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.active_dialog,
            state::ActiveDialog::None,
            "Enter must confirm a committed row even while streaming deltas continue"
        );
        assert_eq!(
            app.studio.read(cx).inspected_session_id(cx),
            Some("w-000"),
            "confirmed row must jump to the matched Work message"
        );
    });
    app.update(&mut vcx, |app, _| {
        stream_active.store(false, Ordering::Release);
        app.quick_search.async_search_barrier = None;
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_structural_change_bumps_revision_and_refreshes_open_search(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-structural-refresh");
    seed_many_workers(&root, 8);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    let agent =
        app.read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    settle_frames(&mut vcx);

    assert_eq!(app.read_with(&vcx, |app, _| app.section), Section::Studio);
    vcx.simulate_resize(gpui::size(px(900.), px(640.)));
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.active_dialog, state::ActiveDialog::QuickSearch);
    });
    let rev_before = agent.search_revision();
    let renamed_sid = agent.create_session().expect("create session");
    agent
        .rename_session(&renamed_sid, "AUDIT_TOKEN RENAMED_UNIQUE_TITLE")
        .expect("rename session");
    let rev_after = agent.search_revision();
    assert!(
        rev_after > rev_before,
        "structural session create/rename must bump search_revision"
    );
    // Open Ctrl+K must refresh automatically (pump drains the update, then
    // the coalesced revision refresh runs) without manual user retyping.
    pump_short_frames(&mut vcx, 24);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search.cached_rows.iter().any(|row| {
                matches!(&row.target, SearchTarget::Session(id) if id == &renamed_sid)
            }),
            "open Quick Search must refresh to expose renamed session title: {:?}",
            app.quick_search.cached_rows
        );
        assert_eq!(
            app.quick_search.cached_key.as_ref().map(|k| k.agent_revision),
            Some(rev_after),
            "refreshed cache key must track the new agent search_revision"
        );
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_router_idless_top_row_cross_page_return_clears_pill(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-idless-return");
    seed_long_router_history_with_idless_window_top(&root, 26);
    // Tall viewport keeps the whole 20-turn `Latest` window visible so its
    // first row (turn 6 ID-less User row) is the logical scroll top.
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 5000.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-long", cx);
        });
    });
    pump_short_frames(&mut vcx, 6);

    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "OLD_ROUTER_NEEDLE", cx);
    });
    pump_short_frames(&mut vcx, 8);
    let msg_idx = app.update(&mut vcx, |app, cx| {
        let rows = app.quick_search_results(cx);
        rows.iter()
            .position(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        session_id,
                        work_id: None,
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if session_id == "r-long" && id == "rt-u-01"
                ) || matches!(
                    &row.target,
                    SearchTarget::Message {
                        session_id,
                        work_id: None,
                        anchor: ChatHistoryAnchor::TurnIndex(1),
                        ..
                    } if session_id == "r-long"
                )
            })
            .expect("Ctrl+K must find off-page Router turn-1 needle")
    });
    app.update(&mut vcx, |app, cx| {
        app.quick_search.selected = 0;
        for _ in 0..msg_idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx, 10);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.notice, None,
            "off-page Router jump must succeed cleanly"
        );
    });
    let return_pill = vcx
        .debug_bounds("chat-quote-return-pill")
        .expect("ID-less top-row jump must expose return-to-origin pill");
    vcx.simulate_click(return_pill.center(), Modifiers::none());
    pump_short_frames(&mut vcx, 10);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.notice, None,
            "returning to an ID-less Router top row must succeed via TurnIndex fallback, not notice.quote_target_missing"
        );
        assert_eq!(
            app.studio.read(cx).agent.active_session_id().as_deref(),
            Some("r-long")
        );
    });
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_none(),
        "clicking return pill to ID-less origin must clear the pill"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_cross_view_router_jump_clears_stale_quote_return(cx: &TestAppContext) {
    let root = test_root("fix06-cross-view-quote");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-main", cx);
        });
    });
    pump_short_frames(&mut vcx, 6);
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "r-main",
                None,
                None,
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::User),
                    id: "r-u-1".to_owned(),
                },
                None,
                cx,
            )
        });
        assert!(res.is_ok(), "in-router message jump must succeed: {res:?}");
    });
    pump_short_frames(&mut vcx, 6);
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_some(),
        "in-router jump must create an unconsumed quote return anchor"
    );
    app.update(&mut vcx, |app, cx| {
        let opened = app.studio.update(cx, |panel, cx| {
            panel.open_work_in_main_stage(
                "r-main",
                "w-alpha",
                "季度报价核对".to_owned(),
                cx,
            )
        });
        assert!(opened, "opening Work stage must succeed");
    });
    pump_short_frames(&mut vcx, 6);
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "已拆分为两个后台工单并行处理", cx);
    });
    pump_short_frames(&mut vcx, 8);
    let idx = app.update(&mut vcx, |app, cx| {
        app.quick_search_results(cx)
            .iter()
            .position(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        session_id,
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if session_id == "r-main" && id == "r-a-1"
                )
            })
            .expect("Ctrl+K must find Router message r-a-1")
    });
    app.update(&mut vcx, |app, cx| {
        app.quick_search.selected = 0;
        for _ in 0..idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx, 10);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        let panel = app.studio.read(cx);
        assert!(
            !panel.is_work_stage_active(),
            "Ctrl+K jump back to Router must leave Work stage"
        );
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-main"));
        assert_eq!(app.notice, None, "cross-view Router jump must succeed");
    });
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_none(),
        "cross-view jump with return_anchor None must clear old quote_return capsule"
    );
    assert!(
        vcx.debug_bounds("chat-quote-highlight-target").is_some(),
        "cross-view Router jump must still highlight the target message"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix05_work_stage_bidirectional_jumps_and_router_work_draft_protection(
    cx: &TestAppContext,
) {
    let root = test_root("fix05-work-drafts-bidir");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-main", cx);
            panel.fill_prompt("Router 未发草稿必须保护", cx);
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-alpha",
                "季度报价核对".to_owned(),
                cx,
            ));
            panel.fill_prompt("Work A 未发草稿必须保护", cx);
        });
    });
    pump_short_frames(&mut vcx, 6);

    // early -> deep inside the same Work
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "w-alpha",
                Some("r-main"),
                Some("w-alpha"),
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "m-alpha-early".to_owned(),
                },
                None,
                cx,
            )
        });
        assert!(
            res.is_ok(),
            "early message jump inside Work must succeed: {res:?}"
        );
    });
    pump_short_frames(&mut vcx, 8);
    assert!(
        vcx.debug_bounds("inspector-message-anchor").is_some(),
        "early jump inside Work must highlight target"
    );
    app.read_with(&vcx, |app, cx| {
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Work A 未发草稿必须保护",
            "early jump inside Work must preserve Work draft"
        );
    });
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "w-alpha",
                Some("r-main"),
                Some("w-alpha"),
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "m-alpha-deep".to_owned(),
                },
                None,
                cx,
            )
        });
        assert!(
            res.is_ok(),
            "deep message jump inside Work must succeed: {res:?}"
        );
    });
    pump_short_frames(&mut vcx, 8);
    let work_scroll = vcx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench must render");
    let work_hl = vcx
        .debug_bounds("inspector-message-anchor")
        .expect("deep jump inside Work must highlight target");
    assert!(
        work_hl.top() >= work_scroll.top() - px(2.)
            && work_hl.bottom() <= work_scroll.bottom() + px(2.),
        "deep jump target {work_hl:?} must scroll inside viewport {work_scroll:?}"
    );
    app.read_with(&vcx, |app, cx| {
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Work A 未发草稿必须保护",
            "deep jump inside Work must preserve Work draft"
        );
    });

    // Work -> Router message jump must restore Router draft without loss.
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "r-main",
                None,
                None,
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::Assistant),
                    id: "r-a-1".to_owned(),
                },
                None,
                cx,
            )
        });
        assert!(
            res.is_ok(),
            "Work -> Router message jump must succeed: {res:?}"
        );
    });
    pump_short_frames(&mut vcx, 8);
    app.read_with(&vcx, |app, cx| {
        let panel = app.studio.read(cx);
        assert!(!panel.is_work_stage_active());
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-main"));
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Router 未发草稿必须保护",
            "returning from Work to Router must restore Router draft"
        );
    });
    assert!(
        vcx.debug_bounds("chat-quote-highlight-target").is_some(),
        "Work -> Router jump must highlight target"
    );

    // Router -> Work re-entry must restore Work draft in the reverse direction.
    app.update(&mut vcx, |app, cx| {
        let opened = app.studio.update(cx, |panel, cx| {
            panel.open_work_in_main_stage(
                "r-main",
                "w-alpha",
                "季度报价核对".to_owned(),
                cx,
            )
        });
        assert!(opened, "Router -> Work re-entry must succeed");
    });
    app.read_with(&vcx, |app, cx| {
        let panel = app.studio.read(cx);
        assert_eq!(panel.active_work_stage_ids(), Some(("r-main", "w-alpha")));
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Work A 未发草稿必须保护",
            "re-entering Work from Router must restore Work draft"
        );
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix05_library_deleted_session_and_artifact_targets_preserve_page_draft_and_drawer(
    cx: &TestAppContext,
) {
    let root = test_root("fix05-library-deleted-targets");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-alpha",
                "季度报价核对".to_owned(),
                cx,
            ));
            panel.fill_prompt("Work A 草稿-库删除目标不得破坏", cx);
            panel.open_workbench_drawer(cx);
        });
    });
    pump_short_frames(&mut vcx, 6);
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Library, cx);
        app.notice = None;
    });
    pump_short_frames(&mut vcx, 6);

    for target in [
        SearchTarget::Session("deleted-session-404".to_owned()),
        SearchTarget::Artifact("deleted-artifact-404".to_owned()),
    ] {
        app.update(&mut vcx, |app, cx| {
            app.notice = None;
            app.activate_quick_search_target(target.clone(), cx);
        });
        pump_short_frames(&mut vcx, 4);
        app.read_with(&vcx, |app, cx| {
            assert_eq!(
                app.notice,
                Some("library.source.unavailable"),
                "missing Session/Artifact target {target:?} must show clear notice"
            );
            assert_eq!(
                app.section,
                Section::Library,
                "missing Session/Artifact target must NOT switch away from Library"
            );
            let panel = app.studio.read(cx);
            assert_eq!(
                panel.active_work_stage_ids(),
                Some(("r-main", "w-alpha")),
                "failed Session/Artifact activate must preserve background Work target"
            );
            assert_eq!(
                panel.compiled_draft_submission(cx).text,
                "Work A 草稿-库删除目标不得破坏",
                "failed Session/Artifact activate must preserve draft"
            );
            assert!(
                panel.is_drawer_open(cx),
                "failed Session/Artifact activate must preserve open drawer"
            );
        });
    }

    // Positive: a real existing Session target still activates and navigates.
    let new_sid = app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        let sid = agent.create_session().expect("create navigation session");
        app.notice = None;
        app.activate_quick_search_target(
            SearchTarget::Session(sid.clone()),
            cx,
        );
        sid
    });
    pump_short_frames(&mut vcx, 6);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notice, None);
        assert_eq!(
            app.studio.read(cx).agent.active_session_id().as_deref(),
            Some(new_sid.as_str()),
            "existing Session target must still open"
        );
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix05_router_folded_and_cross_page_jump_preserves_return_position(
    cx: &TestAppContext,
) {
    let root = test_root("fix05-router-fold-return");
    seed_long_router_history(&root, 26);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-long", cx);
            let _ = panel.fold_current_section(cx);
        });
    });
    pump_short_frames(&mut vcx, 6);

    // Search via real Ctrl+K for turn 1 (which is both folded AND off-page in
    // the 26-turn windowed Router history).
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "OLD_ROUTER_NEEDLE", cx);
    });
    pump_short_frames(&mut vcx, 6);

    let msg_idx = app.update(&mut vcx, |app, cx| {
        let rows = app.quick_search_results(cx);
        rows.iter()
            .position(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Message {
                        session_id,
                        work_id: None,
                        anchor: ChatHistoryAnchor::Message { id, .. },
                        ..
                    } if session_id == "r-long" && id == "rt-u-01"
                )
            })
            .expect("Ctrl+K must find folded/off-page Router message rt-u-01")
    });
    app.update(&mut vcx, |app, cx| {
        for _ in 0..msg_idx {
            app.move_quick_search_selection(1, cx);
        }
        app.confirm_quick_search(cx);
    });
    pump_short_frames(&mut vcx, 8);

    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.notice, None);
        assert_eq!(app.section, Section::Studio);
        let panel = app.studio.read(cx);
        assert!(
            !panel.is_work_stage_active(),
            "Router message jump must stay on Router chat stage"
        );
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-long"));
    });
    assert!(
        vcx.debug_bounds("chat-quote-highlight-target").is_some(),
        "Router off-page/folded message jump must load Around page, expand fold, and highlight target"
    );
    let return_pill = vcx
        .debug_bounds("chat-quote-return-pill")
        .expect("off-page Message jump must expose return-to-origin pill");
    vcx.simulate_click(return_pill.center(), Modifiers::none());
    pump_short_frames(&mut vcx, 8);
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_none(),
        "clicking return-to-origin pill must restore origin position and clear the pill"
    );

    // Also verify off-page `ChatHistoryAnchor::TurnIndex` jump preserves
    // `return_anchor` across `HistoryPageRequest::LocateTurn` -> `focus_loaded_turn`.
    app.update(&mut vcx, |app, cx| {
        let res = app.studio.update(cx, |panel, cx| {
            panel.open_message_in_session(
                "r-long",
                None,
                None,
                ChatHistoryAnchor::TurnIndex(1),
                None,
                cx,
            )
        });
        assert!(res.is_ok(), "off-page TurnIndex jump must succeed: {res:?}");
    });
    pump_short_frames(&mut vcx, 8);
    assert!(
        vcx.debug_bounds("chat-quote-highlight-target").is_some(),
        "off-page TurnIndex jump must load Around page and highlight target"
    );
    let turn_return_pill = vcx
        .debug_bounds("chat-quote-return-pill")
        .expect("off-page TurnIndex jump MUST preserve return_anchor and show return pill");
    vcx.simulate_click(turn_return_pill.center(), Modifiers::none());
    pump_short_frames(&mut vcx, 8);
    assert!(
        vcx.debug_bounds("chat-quote-return-pill").is_none(),
        "clicking TurnIndex return pill must return to origin cleanly"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_service_route_switch_invalidates_open_and_inflight_search(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-route-switch-invalidation");
    seed_many_workers(&root, 8);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);
    select_fixture_router(&app, &mut vcx);

    let agent =
        app.read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    settle_frames(&mut vcx);
    let (rev_before, epoch_before) =
        (agent.search_revision(), agent.service_epoch());
    app.read_with(&vcx, |app, _| {
        assert_ne!(app.quick_search.cached_rows.len(), 0);
        assert_eq!(
            app.quick_search
                .cached_key
                .as_ref()
                .map(|k| k.agent_service_epoch),
            Some(epoch_before)
        );
    });
    let target_label = app.read_with(&vcx, |app, _| {
        app.quick_search
            .cached_rows
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Work { work_id, .. } if work_id == "w-003"
                )
            })
            .expect("AUDIT_TOKEN result must include w-003 Work row")
            .a11y_label
            .clone()
    });
    let row_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&target_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("rendered Quick Search row bounds")
            .bounds()
    });
    let stale_target = app.read_with(&vcx, |app, _| {
        app.quick_search
            .cached_rows
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    SearchTarget::Work { work_id, .. } if work_id == "w-003"
                )
            })
            .expect("cached w-003 Work row")
            .target
            .clone()
    });

    // Trigger an idle service/route transition without signing out ->
    // `agent.service_epoch()` and `agent.search_revision()` MUST advance,
    // and stale `confirm_quick_search` MUST refuse to activate old-epoch rows!
    agent.prepare_for_service_switch(flowy_agent::LlmConfig::default());
    assert!(
        agent.service_epoch() > epoch_before,
        "prepare_for_service_switch must advance agent service_epoch"
    );
    assert!(
        agent.search_revision() > rev_before,
        "prepare_for_service_switch must advance agent search_revision"
    );
    // Mouse activation of an already-rendered row must share the same fence:
    // replay the exact modal `QuickSearchAction::Activate` callback while the
    // cached key is *proven* unaligned. (A raw test-mode click runs pending
    // draws/pumps between mouse-down/up which can legitimately refresh the
    // cache first; this replay pins the stale-cache precondition.) The stale
    // row target is the exact one rendered for `row_bounds`.
    assert!(
        row_bounds.size.width > px(0.) && row_bounds.size.height > px(0.),
        "rendered stale row must expose non-empty click bounds: {row_bounds:?}"
    );
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.quick_search
                .cached_key
                .as_ref()
                .map(|k| k.agent_service_epoch),
            Some(epoch_before),
            "stale cached row must still carry the old agent service epoch"
        );
        assert!(
            app.studio.read(cx).agent.service_epoch() > epoch_before,
            "live agent service epoch must have advanced before stale click replay"
        );
    });
    vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.handle_quick_search_action(
                shell::quick_search::QuickSearchAction::Activate(stale_target),
                window,
                cx,
            );
        });
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.active_dialog,
            state::ActiveDialog::QuickSearch,
            "mouse Activate on stale cached row must be blocked after agent service_epoch shift"
        );
        assert_eq!(
            app.studio.read(cx).active_work_stage_ids(),
            None,
            "blocked stale mouse Activate must not open the old Work target"
        );
        assert_eq!(
            app.quick_search
                .cached_key
                .as_ref()
                .map(|k| k.agent_service_epoch),
            Some(epoch_before),
            "blocked stale Activate must not install a fabricated aligned key"
        );
    });
    // Now invalidate again (the blocked Activate legitimately scheduled a
    // refresh, which may already have committed under the prior epoch) and
    // verify stale keyboard Confirm uses the same guard.
    let epoch_after_click = agent.service_epoch();
    agent.prepare_for_service_switch(flowy_agent::LlmConfig::default());
    assert!(
        agent.service_epoch() > epoch_after_click,
        "second service_epoch shift must advance epoch again"
    );
    app.update(&mut vcx, |app, cx| {
        app.confirm_quick_search(cx);
    });
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.active_dialog,
            state::ActiveDialog::QuickSearch,
            "confirm_quick_search must refuse stale cached rows after agent service_epoch shift"
        );
    });

    // Redrawing triggers fresh refresh under the new `agent_service_epoch`.
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.quick_search
                .cached_key
                .as_ref()
                .map(|k| k.agent_service_epoch),
            Some(agent.service_epoch()),
            "open QuickSearch must refresh cache key to the new agent_service_epoch"
        );
    });
    let refreshed_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&target_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("refreshed Quick Search row bounds")
            .bounds()
    });
    vcx.simulate_click(refreshed_bounds.center(), Modifiers::none());
    pump_short_frames(&mut vcx, 8);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.active_dialog,
            state::ActiveDialog::None,
            "mouse Activate on refreshed epoch row must succeed"
        );
        assert_eq!(
            app.studio.read(cx).inspected_session_id(cx),
            Some("w-003"),
            "refreshed mouse click must inspect w-003"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_ctrlk_baseline_quantification_and_zero_redundant_searches(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-baseline-quant");
    seed_many_workers(&root, 24);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);

    let agent =
        app.read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());

    // A. Empty query open + 5 unchanged redraws.
    agent.reset_search_stats();
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
    });
    pump_short_frames(&mut vcx, 6);
    let after_empty_open = agent.search_stats();
    for _ in 0..5 {
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let empty_redraws = stats_delta(agent.search_stats(), after_empty_open);

    // B. Non-empty query + 5 unchanged redraws (also verifies hidden internal
    //    `[WorkEventBatch]` event is filtered out!).
    agent.reset_search_stats();
    app.update(&mut vcx, |app, cx| {
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    pump_short_frames(&mut vcx, 6);
    let after_query_settle = agent.search_stats();
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search.cached_rows.len() >= 4,
            "query AUDIT_TOKEN must return real matches after boot: {:?}",
            app.quick_search.cached_rows
        );
        assert!(
            app.quick_search
                .cached_rows
                .iter()
                .all(|row| !row.title.contains("INTERNAL_SECRET_EVENT")),
            "hidden SystemEvent must never leak into Quick Search rows"
        );
    });
    for _ in 0..5 {
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let query_redraws = stats_delta(agent.search_stats(), after_query_settle);

    // C. 5 Up/Down selection moves + redraws.
    let before_moves = agent.search_stats();
    for step in 0..5 {
        let delta = if step % 2 == 0 { 1 } else { -1 };
        app.update(&mut vcx, |app, cx| {
            app.move_quick_search_selection(delta, cx);
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let arrow_moves = stats_delta(agent.search_stats(), before_moves);

    // D. Enter confirmation.
    let before_confirm = agent.search_stats();
    app.update(&mut vcx, |app, cx| {
        app.confirm_quick_search(cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let confirm_stats = stats_delta(agent.search_stats(), before_confirm);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.active_dialog,
            state::ActiveDialog::None,
            "confirming a settled hit must close Quick Search"
        );
    });

    // E. Continuous typing ("a" -> "au" -> "aud") + scope switches.
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
    });
    pump_short_frames(&mut vcx, 6);
    let before_typing = agent.search_stats();
    for text in ["a", "au", "aud"] {
        app.update(&mut vcx, |app, cx| {
            let query = app.quick_search.query.clone();
            app.set_input_text(&query, text, cx);
        });
        pump_short_frames(&mut vcx, 6);
    }
    let typing_stats = stats_delta(agent.search_stats(), before_typing);

    let before_scope = agent.search_stats();
    for scope in [SearchScope::Works, SearchScope::Messages, SearchScope::All] {
        vcx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.set_quick_search_scope(scope, window, cx);
            });
        });
        pump_short_frames(&mut vcx, 6);
    }
    let scope_stats = stats_delta(agent.search_stats(), before_scope);

    eprintln!(
        "[FIX-06 METRICS] empty_open={after_empty_open:?} empty_5_redraws={empty_redraws:?} \
         query_settle={after_query_settle:?} query_5_redraws={query_redraws:?} \
         arrow_5_moves={arrow_moves:?} confirm={confirm_stats:?} \
         typing_3_steps={typing_stats:?} scope_3_switches={scope_stats:?}"
    );

    assert_eq!(
        after_empty_open.precise_calls, 1,
        "opening empty Ctrl+K should trigger exactly 1 background search: {after_empty_open:?}"
    );
    assert_eq!(
        after_query_settle.precise_calls, 1,
        "settling one query should trigger exactly 1 search_precise call: {after_query_settle:?}"
    );
    assert_eq!(
        after_query_settle.deletion_plan_fs_checks, 1,
        "search_precise must check deletion plans in 1 dir read, not O(W): {after_query_settle:?}"
    );
    assert_eq!(
        after_query_settle.workers_materialized, 4,
        "search_precise must materialize only the 4 matching workers, not all 24: {after_query_settle:?}"
    );
    assert_eq!(
        typing_stats.precise_calls, 3,
        "3 distinct typing steps must trigger 3 background searches (not 12): {typing_stats:?}"
    );
    assert_eq!(
        scope_stats.precise_calls, 3,
        "3 scope switches must trigger 3 background searches (not 11): {scope_stats:?}"
    );
    assert_eq!(
        (empty_redraws.precise_calls, empty_redraws.session_calls),
        (0, 0),
        "FIX-06: empty-query redraws must execute 0 redundant searches: {empty_redraws:?}"
    );
    assert_eq!(
        (query_redraws.precise_calls, query_redraws.session_calls),
        (0, 0),
        "FIX-06: same-query redraws must execute 0 redundant searches: {query_redraws:?}"
    );
    assert_eq!(
        (arrow_moves.precise_calls, arrow_moves.session_calls),
        (0, 0),
        "FIX-06: Up/Down arrow moves must execute 0 redundant searches: {arrow_moves:?}"
    );
    assert_eq!(
        (confirm_stats.precise_calls, confirm_stats.session_calls),
        (0, 0),
        "FIX-06: Enter confirm must execute 0 redundant searches: {confirm_stats:?}"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix06_async_out_of_order_invalidation_locale_and_account_boundary_isolation(
    cx: &TestAppContext,
) {
    let root = test_root("fix06-invalidation-races");
    seed_duplicate_title_workers(&root);
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 720.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
    });
    wait_for_agent_ready(cx, &mut vcx, &app);

    // 1. Out-of-order async completion fence: hold slow query `"alpha-only-marker"`
    //    behind a barrier while newer query `"beta-only-marker"` completes first.
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let alpha_entered = Arc::new(AtomicBool::new(false));
    let gate_bg = Arc::clone(&gate);
    let entered_bg = Arc::clone(&alpha_entered);
    app.update(&mut vcx, |app, cx| {
        app.quick_search.async_search_barrier = Some(Arc::new(move |q, _| {
            if q == "alpha-only-marker" {
                entered_bg.store(true, Ordering::Release);
                let (lock, cvar) = &*gate_bg;
                drop(
                    cvar.wait_while(lock.lock().unwrap(), |open| !*open)
                        .unwrap(),
                );
            }
        }));
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "alpha-only-marker", cx);
    });
    // Draw once to launch slow background search #1, without parking on it.
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !alpha_entered.load(Ordering::Acquire)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Now user rapidly types newer query `"beta-only-marker"`.
    app.update(&mut vcx, |app, cx| {
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "beta-only-marker", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    // Release old `"alpha-only-marker"` AFTER `"beta-only-marker"` was dispatched.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, _| {
        app.quick_search.async_search_barrier = None;
        assert!(
            app.quick_search.cached_rows.iter().any(|r| {
                matches!(
                    &r.target,
                    SearchTarget::Message { work_id: Some(w), .. } if w == "w-beta"
                )
            }),
            "newer query beta-only-marker must win: {:?}",
            app.quick_search.cached_rows
        );
        assert!(
            app.quick_search.cached_rows.iter().all(|r| {
                !matches!(
                    &r.target,
                    SearchTarget::Message { work_id: Some(w), .. } if w == "w-alpha"
                )
            }),
            "late out-of-order alpha result must NEVER overwrite beta rows"
        );
    });

    // 2. Clear query -> returns empty-query defaults, not stale query hits.
    app.update(&mut vcx, |app, cx| {
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "", cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search
                .cached_rows
                .iter()
                .any(|r| matches!(r.target, SearchTarget::NavigateBoard)),
            "clearing query must restore empty-query quick actions"
        );
    });

    // 3. Library artifact update invalidates cache and surfaces new deliverable.
    app.update(&mut vcx, |app, cx| {
        let item = LibraryItem {
            id: "art-fresh-99".to_owned(),
            title: "FRESH_DELIVERABLE_QUARTERLY".to_owned(),
            original_name: "fresh_quarterly.pdf".to_owned(),
            description: String::new(),
            category: Category::Document,
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: Some(1024),
            extension: ".pdf".to_owned(),
            media_type: Some("application/pdf".to_owned()),
            delivered_at_ms: 1_700_000_099_000,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: "r-main".to_owned(),
            source_title: "主对话总控".to_owned(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        };
        app.library.update(cx, |lib, cx| {
            lib.set_items(vec![item.clone()], cx);
        });
        app.on_artifact_library_event(
            &shell::artifact_library::ArtifactLibraryEvent::ArtifactsLoaded(
                vec![item],
            ),
            cx,
        );
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "FRESH_DELIVERABLE_QUARTERLY", cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search.cached_rows.iter().any(|r| {
                matches!(&r.target, SearchTarget::Artifact(id) if id == "art-fresh-99")
            }),
            "library update must invalidate cache and surface art-fresh-99"
        );
    });

    // 4. Locale switch updates cached localized labels/status matching.
    app.update(&mut vcx, |app, cx| {
        app.choose_locale(crate::i18n::Locale::En, cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "done", cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.quick_search.cached_key.as_ref().map(|k| k.locale),
            Some(crate::i18n::Locale::En),
            "locale switch must invalidate and recompute cache under En"
        );
    });

    // 5. Session creation & deletion invalidates cache via `agent.search_revision()`.
    let temp_sid = app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        let sid = agent.create_session().expect("create temp session");
        agent
            .rename_session(&sid, "EPHEMERAL_DELETE_TARGET")
            .expect("rename temp session");
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "EPHEMERAL_DELETE_TARGET", cx);
        sid
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search.cached_rows.iter().any(|r| {
                matches!(&r.target, SearchTarget::Session(id) if id == &temp_sid)
            }),
            "newly created session must appear in Quick Search"
        );
    });
    app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        let _ = agent.delete_session(&temp_sid);
        app.maybe_refresh_quick_search(cx);
    });
    // Revision-only refresh is intentionally coalesced behind the 150ms
    // throttle; pump virtual frames past that window before asserting.
    pump_short_frames(&mut vcx, 24);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.quick_search.cached_rows.iter().all(|r| {
                !matches!(&r.target, SearchTarget::Session(id) if id == &temp_sid)
            }),
            "deleted session must vanish after cache invalidation"
        );
    });

    // 6. Close/reopen + Sign-out / account switch boundary: 0 stale-identity rows!
    app.update(&mut vcx, |app, cx| {
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_ne!(app.quick_search.cached_rows.len(), 0);
    });
    // Close via toggle -> clears cached_rows & cancels tasks.
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
    });
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        assert_eq!(app.quick_search.cached_rows.len(), 0);
        assert!(app.quick_search.cached_key.is_none());
    });
    // Reopen, trigger search, then simulate direct account switch (`SignedIn`)
    // AND `sign_out` -> 0 stale-identity rows in both boundaries!
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_ne!(app.quick_search.cached_rows.len(), 0);
    });
    app.update(&mut vcx, |app, cx| {
        app.on_auth_event(
            &auth::AuthEvent::SignedIn(flowy_auth::Session {
                access_token: "acct-b-token".into(),
                email: "b@example.com".into(),
                display_name: "Account B".into(),
                user_id: Some(2),
            }),
            cx,
        );
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        assert_eq!(
            app.quick_search.cached_rows.len(),
            0,
            "account switch (SignedIn) must leave 0 stale-identity rows"
        );
        assert!(app.quick_search.cached_key.is_none());
    });
    // Now reopen, populate cache again, and sign out -> 0 stale rows & closed modal.
    app.update(&mut vcx, |app, cx| {
        app.open_search(cx);
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "AUDIT_TOKEN", cx);
    });
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.sign_out(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.screen, Screen::Login);
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        assert_eq!(
            app.quick_search.cached_rows.len(),
            0,
            "sign_out must leave 0 stale-identity rows in Quick Search cache"
        );
        assert!(app.quick_search.cached_key.is_none());
        assert!(app.quick_search.pending_task.is_none());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
