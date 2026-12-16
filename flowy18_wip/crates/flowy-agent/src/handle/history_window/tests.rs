use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent_core::{
    AutomationResultMetadata, AutomationRunOutcome, ContentBlock, Message,
    MessageSource, PendingCard, PendingRouterFollowup, QuestionResultRecord,
    Role, SessionOrigin, SessionRecord, SessionRole, WorkAccessMode,
};
use serde_json::json;

use super::index::snap_line_cut_to_turn_boundary;
use super::*;
use crate::config::LlmConfig;
use crate::handle::LiveSessionState;
use crate::projection::{ChatProjection, FileChangeKind, FileEntry};

fn temp_root(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join(format!("flowy-hw-{tag}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_turn_lines(
    t: usize,
    heavy: bool,
    with_extras: bool,
    shared_collision_at: Option<(usize, usize)>,
) -> Vec<ChatLine> {
    let u_id = if shared_collision_at.is_some_and(|(ut, _)| ut == t) {
        "shared-id".to_owned()
    } else {
        format!("u-{t:06}")
    };
    let text = if t > 0 && t.is_multiple_of(20) {
        "重复核对这条历史记录".to_owned()
    } else {
        format!("Question {t}")
    };
    let reply = if heavy {
        format!("HEAVY-{t}-{}", "x".repeat(300 * 1024))
    } else {
        format!("Answer {t}")
    };
    let mut out = vec![
        ChatLine::User {
            text,
            message_id: Some(u_id),
            submission: None,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: format!("doc-{t}.md"),
            call_id: format!("c-{t:06}"),
            running: false,
        },
        ChatLine::ToolResult {
            text: format!("ok-{t}"),
            is_error: false,
        },
        ChatLine::Assistant {
            text: reply,
            message_id: Some(format!("a-{t:06}")),
        },
    ];
    if shared_collision_at.is_some_and(|(_, at)| at == t) {
        out.push(ChatLine::Artifact {
            artifact_id: "shared-id".into(),
        });
    }
    if with_extras && t > 0 && t.is_multiple_of(25) {
        out.push(ChatLine::FileChanges {
            files: vec![FileEntry {
                path: format!("out/file-{t}.md"),
                change: FileChangeKind::Update,
                added: 4,
                removed: 1,
                binary: false,
            }],
        });
        out.push(ChatLine::Artifact {
            artifact_id: format!("art-{t:06}"),
        });
        out.push(ChatLine::Verification {
            report_id: format!("rep-{t:06}"),
            artifact_path: format!("out/file-{t}.md"),
            artifact_hash: format!("hash-{t:06}"),
            ok: !t.is_multiple_of(50),
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        });
    }
    out
}

fn make_turn_messages(t: usize) -> Vec<Message> {
    let text = if t > 0 && t.is_multiple_of(20) {
        "重复核对这条历史记录".to_owned()
    } else {
        format!("Question {t}")
    };
    vec![
        Message {
            id: format!("u-{t:06}"),
            role: Role::User,
            content: vec![ContentBlock::text(text)],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: format!("a-{t:06}"),
            role: Role::Assistant,
            content: vec![ContentBlock::text(format!("Answer {t}"))],
            source: MessageSource::Model {
                provider: "mock".into(),
                model: "mock".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ]
}

fn req(
    sid: &str,
    dir: ChatHistoryDirection,
    max_turns: usize,
) -> ChatHistoryWindowRequest {
    ChatHistoryWindowRequest {
        session_id: sid.to_owned(),
        view_instance: 1,
        request_seq: 1,
        direction: dir,
        max_turns,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    }
}

fn seed_router_handle(
    tag: &str,
    sid: &str,
    turns: usize,
    with_extras: bool,
    heavy_turn: Option<usize>,
    shared_collision: Option<(usize, usize)>,
) -> (AgentHandle, PathBuf) {
    let root = temp_root(tag);
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let mut msgs = Vec::with_capacity(turns * 2);
    let mut lines = Vec::with_capacity(turns * 4);
    for t in 0..turns {
        msgs.extend(make_turn_messages(t));
        lines.extend(make_turn_lines(
            t,
            heavy_turn == Some(t),
            with_extras,
            shared_collision,
        ));
    }
    engine
        .insert_session(SessionRecord {
            id: sid.to_owned(),
            title: "long".into(),
            titled: true,
            updated_at: 1_000,
            role: SessionRole::Router,
            origin: SessionOrigin::Home,
            messages: msgs,
            ..SessionRecord::default()
        })
        .unwrap();
    let mut live_state = LiveSessionState {
        projection: ChatProjection::from_lines(lines),
        title: "long".into(),
        titled: true,
        pinned: false,
        archived: false,
        auto_title_pending: false,
        auto_title_in_flight: false,
        auto_title_attempts: 0,
        title_signal: flowy_agent_core::types::CancelToken::new(),
        status: TurnStatus::Completed,
        updated_at: 1_000,
        turn_started_at: None,
        workspace: None,
        origin: SessionOrigin::Home,
        session_workspace: None,
        heartbeat: None,
        role: SessionRole::Router,
        root_session_id: None,
        access_mode: WorkAccessMode::ReadWrite,
        active_turn_is_internal: false,
        active_turn_prev_status: None,
        card_receipts: BTreeMap::new(),
        active_dispatch_receipt_id: None,
        last_route_key: None,
        matter_id: None,
        created_in_service_epoch: None,
    };
    live_state.status = TurnStatus::Completed;
    lock(&handle.inner.state.live).insert(sid.to_owned(), live_state);
    *lock(&handle.inner.state.active) = Some(sid.to_owned());
    (handle, root)
}

#[test]
fn h01_three_hundred_ninety_nine_cuts_on_hundred_four_line_turns() {
    let (handle, root) =
        seed_router_handle("cuts", "r-cuts", 100, false, None, None);
    let turn_starts: Vec<usize> = (0..100).map(|t| t * 4).collect();
    let mut exact = 0_usize;
    let mut internal = 0_usize;
    for cut in 1..400_usize {
        let (snapped_turn, is_exact) =
            snap_line_cut_to_turn_boundary(&turn_starts, cut);
        if is_exact {
            exact += 1;
            assert_eq!(snapped_turn * 4, cut);
        } else {
            internal += 1;
            assert_eq!(snapped_turn, cut / 4);
        }
    }
    assert_eq!(
        exact, 99,
        "100 four-line turns have exactly 99 interior boundaries"
    );
    assert_eq!(internal, 300, "300 of 399 cuts lie strictly inside a turn");

    // Anchoring `Around` any row kind inside every turn must always yield complete 4-line turns.
    for t in [0_usize, 1, 49, 50, 99] {
        for anchor in [
            ChatHistoryAnchor::Message {
                kind: Some(ChatHistoryRowKind::User),
                id: format!("u-{t:06}"),
            },
            ChatHistoryAnchor::Message {
                kind: Some(ChatHistoryRowKind::ToolCall),
                id: format!("c-{t:06}"),
            },
            ChatHistoryAnchor::Message {
                kind: Some(ChatHistoryRowKind::Assistant),
                id: format!("a-{t:06}"),
            },
        ] {
            let win = handle.chat_history_window(&req(
                "r-cuts",
                ChatHistoryDirection::Around(anchor),
                10,
            ));
            assert_eq!(win.outcome, ChatHistoryWindowOutcome::Loaded);
            assert!(t >= win.first_turn_index && t < win.end_turn_index);
            assert_eq!(
                win.history.rows.len(),
                (win.end_turn_index - win.first_turn_index) * 4
            );
            assert!(matches!(
                win.history.rows.first(),
                Some(ChatLine::User { .. })
            ));
            assert!(matches!(
                win.history.rows.last(),
                Some(ChatLine::Assistant { .. })
            ));
        }
    }
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn h01_bidirectional_walk_matches_full_chat_history_verbatim() {
    for (turns, page, heavy) in
        [(25, 10, None), (250, 20, Some(120)), (2_500, 20, None)]
    {
        let sid = format!("r-{turns}");
        let collision = (turns >= 250).then_some((10, 200));
        let (handle, root) = seed_router_handle(
            &format!("walk-{turns}"),
            &sid,
            turns,
            true,
            heavy,
            collision,
        );
        let full = handle.chat_history();

        // Walk backward from Latest to turn 0.
        let mut pages = Vec::new();
        let mut cursor = handle.chat_history_window(&req(
            &sid,
            ChatHistoryDirection::Latest,
            page,
        ));
        assert_eq!(cursor.outcome, ChatHistoryWindowOutcome::Loaded);
        assert_eq!(cursor.stats.full_session_clones, 0);
        let latest_rev = cursor.revision;
        let latest_sum_rev = cursor.summary.as_ref().unwrap().revision;
        pages.push(cursor.clone());
        while cursor.has_older {
            let anchor = cursor.oldest_anchor.clone().unwrap();
            let next = handle.chat_history_window(&req(
                &sid,
                ChatHistoryDirection::Before(anchor),
                page,
            ));
            assert_eq!(next.outcome, ChatHistoryWindowOutcome::Loaded);
            assert!(
                !next.stats.index_rebuilt,
                "steady-state walk must not rebuild"
            );
            assert_eq!(next.stats.full_session_clones, 0);
            assert_eq!(next.end_turn_index, cursor.first_turn_index);
            pages.push(next.clone());
            cursor = next;
        }
        assert_eq!(cursor.first_turn_index, 0);
        pages.reverse();
        let mut back_rows = Vec::new();
        let mut back_roles = Vec::new();
        for p in &pages {
            back_rows.extend(p.history.rows.clone());
            back_roles.extend(p.history.roles.clone());
        }
        assert_eq!(
            back_rows, full.rows,
            "backward walk rows mismatch at {turns}"
        );
        assert_eq!(
            back_roles, full.roles,
            "backward walk roles mismatch at {turns}"
        );

        // Verify oversized turn still made forward progress as a single complete page.
        if let Some(ht) = heavy {
            let hp = pages
                .iter()
                .find(|p| ht >= p.first_turn_index && ht < p.end_turn_index)
                .expect("heavy turn present");
            assert_eq!(hp.end_turn_index - hp.first_turn_index, 1);
        }

        // Walk forward from page 0 to end.
        let mut fwd_rows = pages[0].history.rows.clone();
        let mut cur = pages[0].clone();
        while cur.has_newer {
            let anchor = cur.newest_anchor.clone().unwrap();
            let next = handle.chat_history_window(&req(
                &sid,
                ChatHistoryDirection::After(anchor),
                page,
            ));
            assert_eq!(next.outcome, ChatHistoryWindowOutcome::Loaded);
            assert!(!next.stats.index_rebuilt);
            assert_eq!(next.first_turn_index, cur.end_turn_index);
            fwd_rows.extend(next.history.rows.clone());
            cur = next;
        }
        assert_eq!(
            fwd_rows, full.rows,
            "forward walk rows mismatch at {turns}"
        );

        // Unchanged fast path must copy 0 lines.
        let mut r = req(&sid, ChatHistoryDirection::Latest, page);
        r.known_revision = Some(latest_rev);
        r.known_summary_revision = Some(latest_sum_rev);
        let unchanged = handle.chat_history_window(&r);
        assert_eq!(unchanged.outcome, ChatHistoryWindowOutcome::Unchanged);
        assert_eq!(unchanged.stats.copied_lines, 0);
        assert_eq!(unchanged.stats.copied_bytes, 0);
        assert!(!unchanged.stats.index_rebuilt);
        assert!(unchanged.summary.is_none());

        // Cross-kind ID collision check ("shared-id" on User turn 10 vs Artifact turn 200).
        if collision.is_some() {
            let msg_win = handle.chat_history_window(&req(
                &sid,
                ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
                    kind: None,
                    id: "shared-id".into(),
                }),
                6,
            ));
            assert!(
                10 >= msg_win.first_turn_index && 10 < msg_win.end_turn_index
            );
            let art_win = handle.chat_history_window(&req(
                &sid,
                ChatHistoryDirection::Around(ChatHistoryAnchor::Artifact(
                    "shared-id".into(),
                )),
                6,
            ));
            assert!(
                200 >= art_win.first_turn_index && 200 < art_win.end_turn_index
            );
            assert!(handle.session_contains_artifact(&sid, "shared-id"));
            assert!(
                !handle.session_contains_artifact(&sid, "no-such-artifact")
            );
        }

        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn h01_hundred_thousand_messages_stress_bounded_window() {
    let (handle, root) =
        seed_router_handle("stress100k", "r-100k", 25_000, false, None, None);
    let first = handle.chat_history_window(&req(
        "r-100k",
        ChatHistoryDirection::Latest,
        DEFAULT_HISTORY_WINDOW_TURNS,
    ));
    assert_eq!(first.total_source_lines, 100_000);
    assert_eq!(first.total_turns, 25_000);
    assert_eq!(first.first_turn_index, 24_980);
    assert_eq!(first.end_turn_index, 25_000);
    assert_eq!(first.history.rows.len(), 80);
    assert_eq!(first.stats.full_session_clones, 0);

    // Streaming delta must NOT rebuild the 100k index or copy > 1 window.
    if let Some(s) = lock(&handle.inner.state.live).get_mut("r-100k") {
        s.status = TurnStatus::Running;
        s.projection.apply_text("streaming delta");
    }
    let delta = handle.chat_history_window(&ChatHistoryWindowRequest {
        known_revision: Some(first.revision),
        known_summary_revision: first.summary.as_ref().map(|s| s.revision),
        ..req(
            "r-100k",
            ChatHistoryDirection::Latest,
            DEFAULT_HISTORY_WINDOW_TURNS,
        )
    });
    assert_eq!(delta.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(!delta.stats.index_rebuilt);
    assert_eq!(delta.stats.scanned_lines, 0);
    assert_eq!(delta.stats.copied_lines, 81);
    assert_eq!(delta.stats.full_session_clones, 0);
    assert!(delta.summary.is_none());

    // Cross-page Around(u-000000) jumps straight to turn 0 without rebuilding.
    let head = handle.chat_history_window(&req(
        "r-100k",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::User),
            id: "u-000000".into(),
        }),
        DEFAULT_HISTORY_WINDOW_TURNS,
    ));
    assert_eq!(head.first_turn_index, 0);
    assert_eq!(head.end_turn_index, 20);
    assert!(!head.stats.index_rebuilt);
    assert_eq!(head.stats.copied_lines, 80);

    // While viewing 0..20 (`has_newer == true`), a tail streaming delta must
    // return `Unchanged` with 0 copied lines and 0 scanned lines.
    {
        let mut live = lock(&handle.inner.state.live);
        live.get_mut("r-100k")
            .unwrap()
            .projection
            .apply_text(" tail-more");
    }
    let head_unchanged =
        handle.chat_history_window(&ChatHistoryWindowRequest {
            known_revision: Some(head.revision),
            known_summary_revision: head
                .summary
                .as_ref()
                .map(|s| s.revision)
                .or_else(|| first.summary.as_ref().map(|s| s.revision)),
            ..req(
                "r-100k",
                ChatHistoryDirection::Range {
                    first_turn: 0,
                    end_turn: 20,
                },
                DEFAULT_HISTORY_WINDOW_TURNS,
            )
        });
    assert_eq!(head_unchanged.outcome, ChatHistoryWindowOutcome::Unchanged);
    assert_eq!(head_unchanged.stats.copied_lines, 0);
    assert_eq!(head_unchanged.stats.scanned_lines, 0);
    assert!(!head_unchanged.stats.index_rebuilt);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn h03_last_twenty_turns_keep_global_indices_and_child_cards_and_followups() {
    let (handle, root) =
        seed_router_handle("h03", "r-h03", 100, false, None, None);
    let engine = lock(&handle.inner.engine).clone().unwrap();

    // Inject dispatch_work on turn 0 and turn 95, plus an existing artifact on turn 5
    // (outside the 80..100 window), plus an AutomationResult on turn 92.
    let mut rebuilt = Vec::new();
    for t in 0..100_usize {
        rebuilt.extend(make_turn_lines(t, false, false, None));
        if t == 0 {
            rebuilt.push(ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "w-0".into(),
                call_id: "dc-0".into(),
                running: false,
            });
            rebuilt.push(ChatLine::ToolResult {
                text: json!({"work_id":"w-0","receipt_id":"rc-0"}).to_string(),
                is_error: false,
            });
        } else if t == 5 {
            rebuilt.push(ChatLine::Artifact {
                artifact_id: "art-dup-early".into(),
            });
        } else if t == 92 {
            rebuilt.push(ChatLine::AutomationResult {
                text: "auto digest".into(),
                meta: Some(Box::new(AutomationResultMetadata {
                    automation_id: "auto-1".into(),
                    run_id: "run-92".into(),
                    title: "Daily".into(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: "run".into(),
                    full_body: None,
                })),
            });
        } else if t == 95 {
            rebuilt.push(ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "w-95".into(),
                call_id: "dc-95".into(),
                running: false,
            });
            rebuilt.push(ChatLine::ToolResult {
                text: json!({"work_id":"w-95","receipt_id":"rc-95"})
                    .to_string(),
                is_error: false,
            });
        }
    }
    lock(&handle.inner.state.live)
        .get_mut("r-h03")
        .unwrap()
        .projection = ChatProjection::from_lines(rebuilt);

    // Add child worker w-95 emitting a duplicate of `art-dup-early` (must NOT
    // re-appear in 80..100!) and a fresh artifact `art-w95`, plus a Verification.
    let mut rec = engine.session("r-h03").unwrap();
    rec.card_origins.insert("card-t0".into(), "u-000000".into());
    rec.card_origins
        .insert("card-t95".into(), "u-000095".into());
    rec.pending_cards.push(PendingCard::Disambiguation {
        card_id: "card-t0".into(),
        created_at_ms: 100,
        prompt: "early".into(),
        impact_boundary: "local".into(),
        options: Vec::new(),
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    });
    rec.pending_cards.push(PendingCard::Disambiguation {
        card_id: "card-t95".into(),
        created_at_ms: 200,
        prompt: "late".into(),
        impact_boundary: "local".into(),
        options: Vec::new(),
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    });
    rec.question_results.push(QuestionResultRecord {
        result_key: "rk-85".into(),
        origin_message_id: Some("u-000085".into()),
        worker_id: "w-85".into(),
        worker_title: "Worker 85".into(),
        body: "Conclusion for turn 85".into(),
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        is_error: false,
        legacy_fallback: false,
        contract_revision: 1,
        ..QuestionResultRecord::default()
    });
    rec.pending_router_followups.push(PendingRouterFollowup {
        submission_id: "sub-queued-1".into(),
        text: "queued followup".into(),
        reply_to_object_id: None,
        created_at_ms: 999,
        submission: None,
    });
    engine.insert_session(rec).unwrap();

    engine
        .insert_session(SessionRecord {
            id: "w-95".into(),
            role: SessionRole::Worker,
            root_session_id: Some("r-h03".into()),
            active_task_version: Some(1),
            ..SessionRecord::default()
        })
        .unwrap();
    let mut w_receipts = BTreeMap::new();
    w_receipts.insert("artifact:art-dup-early".into(), "rc-95".into());
    w_receipts.insert("artifact:art-w95".into(), "rc-95".into());
    lock(&handle.inner.state.live).insert(
        "w-95".into(),
        LiveSessionState {
            projection: ChatProjection::from_lines(vec![
                ChatLine::Artifact {
                    artifact_id: "art-dup-early".into(),
                },
                ChatLine::Artifact {
                    artifact_id: "art-w95".into(),
                },
            ]),
            title: "w95".into(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: flowy_agent_core::types::CancelToken::new(),
            status: TurnStatus::Completed,
            updated_at: 1_000,
            turn_started_at: None,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            heartbeat: None,
            role: SessionRole::Worker,
            root_session_id: Some("r-h03".into()),
            access_mode: WorkAccessMode::ReadOnly,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: w_receipts,
            active_dispatch_receipt_id: Some("rc-95".into()),
            last_route_key: None,
            matter_id: None,
            created_in_service_epoch: None,
        },
    );

    let full = handle.chat_history();
    let latest = handle.chat_history_window(&req(
        "r-h03",
        ChatHistoryDirection::Latest,
        20,
    ));
    assert_eq!(latest.first_turn_index, 80);
    assert_eq!(latest.end_turn_index, 100);
    assert_eq!(latest.history.pending_user_rows, 1);

    // Every status badge in `latest` must carry its true global turn_index >= 80 (never turn 0!).
    assert!(
        latest
            .history
            .question_statuses
            .iter()
            .all(|qs| qs.turn_index >= 80),
        "leaked off-window status into 80..100: {:?}",
        latest.history.question_statuses
    );
    let expected_tail_statuses: Vec<_> = full
        .question_statuses
        .iter()
        .filter(|qs| qs.turn_index >= 80)
        .cloned()
        .collect();
    assert_eq!(latest.history.question_statuses, expected_tail_statuses);

    // `art-dup-early` already lived at turn 5, so it must NOT be duplicated in 80..100.
    assert!(
        !latest
            .history
            .rows
            .iter()
            .any(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == "art-dup-early"))
    );
    assert!(
        latest
            .history
            .rows
            .iter()
            .any(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == "art-w95"))
    );
    assert!(handle.session_contains_artifact("r-h03", "art-dup-early"));
    assert!(handle.session_contains_artifact("r-h03", "art-w95"));

    // Summary recent_sent_prompts capped at 64 and includes queued followup at end.
    let summary = latest.summary.as_ref().unwrap();
    assert!(summary.recent_sent_prompts.len() <= MAX_RECENT_SENT_PROMPTS);
    assert!(matches!(
        summary.recent_sent_prompts.last(),
        Some(ChatLine::User { text, .. }) if text == "queued followup"
    ));

    // Zero-clone attention resolution matches global turns 0 and 95.
    let attns = handle.session_attention_items("r-h03");
    let turn_attns = handle.session_turn_attentions("r-h03", &attns);
    assert!(turn_attns.iter().any(|(t, _)| *t == 0));
    assert!(turn_attns.iter().any(|(t, _)| *t == 95));

    // Around qres:rk-85 jumps directly to turn 85.
    let qr_win = handle.chat_history_window(&req(
        "r-h03",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: None,
            id: "qres:rk-85".into(),
        }),
        4,
    ));
    assert!(85 >= qr_win.first_turn_index && 85 < qr_win.end_turn_index);

    // Full backward walk matches `full.rows` and `full.roles` verbatim.
    let mut all_pages = vec![latest.clone()];
    let mut cur = latest;
    while cur.has_older {
        let next = handle.chat_history_window(&req(
            "r-h03",
            ChatHistoryDirection::Before(cur.oldest_anchor.clone().unwrap()),
            20,
        ));
        all_pages.push(next.clone());
        cur = next;
    }
    all_pages.reverse();
    let mut rows = Vec::new();
    let mut roles = Vec::new();
    for p in all_pages {
        rows.extend(p.history.rows);
        roles.extend(p.history.roles);
    }
    assert_eq!(rows, full.rows);
    assert_eq!(roles, full.roles);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn h01_missing_session_anchor_and_target_outcomes() {
    let (handle, root) =
        seed_router_handle("miss", "r-miss", 10, false, None, None);
    assert_eq!(
        handle
            .chat_history_window(&req(
                "no-session",
                ChatHistoryDirection::Latest,
                5
            ))
            .outcome,
        ChatHistoryWindowOutcome::SessionMissing
    );
    assert_eq!(
        handle
            .chat_history_window(&req(
                "r-miss",
                ChatHistoryDirection::Before(ChatHistoryAnchor::Message {
                    kind: None,
                    id: "deleted".into(),
                }),
                5,
            ))
            .outcome,
        ChatHistoryWindowOutcome::AnchorMissing
    );
    assert_eq!(
        handle
            .chat_history_window(&req(
                "r-miss",
                ChatHistoryDirection::Around(ChatHistoryAnchor::Artifact(
                    "gone".into(),
                )),
                5,
            ))
            .outcome,
        ChatHistoryWindowOutcome::TargetMissing
    );
    let clamped = handle.chat_history_window(&req(
        "r-miss",
        ChatHistoryDirection::Range {
            first_turn: 8,
            end_turn: 99,
        },
        5,
    ));
    assert_eq!((clamped.first_turn_index, clamped.end_turn_index), (8, 10));
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}
