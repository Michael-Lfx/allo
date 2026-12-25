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
            call_id: String::new(),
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
                call_id: String::new(),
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
                call_id: String::new(),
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
    rec.dispatch_requests.insert(
        "dc-95".into(),
        DispatchRecord {
            request_id: "dc-95".into(),
            fingerprint: "fp-95".into(),
            worker_id: "w-95".into(),
            receipt_id: "rc-95".into(),
            origin_message_id: Some("u-000095".into()),
            dispatch_identity: None,
            created_at_ms: 100,
        },
    );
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
        turn_scope: Some(flowy_agent_core::TurnScope::home()),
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

    // Only the Worker changes. A Router poll must still deliver both events.
    let mut poll = req("r-h03", ChatHistoryDirection::Latest, 20);
    lock(&handle.inner.state.live)
        .get_mut("w-95")
        .unwrap()
        .projection
        .push_tool_call("web_search", "private", "search");
    let started = handle.chat_history_window(&poll);
    assert_eq!(started.child_activity["w-95"].started_ms, Some(100));
    assert!(matches!(
        started.child_activity["w-95"].rows.as_ref(),
        [ChatLine::ToolCall { running: true, .. }]
    ));
    lock(&handle.inner.state.live)
        .get_mut("w-95")
        .unwrap()
        .projection
        .finish_tool_call(
            "search",
            r#"{"status":"parsed","results":[{"url":"https://example.org"}]}"#,
            false,
        );
    poll.known_revision = Some(started.revision);
    let finished = handle.chat_history_window(&poll);
    assert_ne!(started.revision, finished.revision);
    assert_eq!(finished.history.rows, started.history.rows);
    assert!(
        matches!(finished.child_activity["w-95"].rows.last(),Some(ChatLine::ToolResult{text,..}) if text.contains("example.org"))
    );

    let mut rec = engine.session("r-h03").unwrap();
    rec.pending_cards.clear();
    let result = QuestionResultRecord {
        worker_id: "w-95".into(),
        origin_message_id: Some("u-000095".into()),
        receipt_id: Some("rc-95".into()),
        result_key: "result-95".into(),
        body: "Three routes found".into(),
        contract_revision: 1,
        delivered_to_chat: true,
        updated_at_ms: 4200,
        ..Default::default()
    };
    rec.question_results.push(result.clone());
    rec.question_results.push(QuestionResultRecord {
        receipt_id: Some("different".into()),
        body: "Wrong receipt".into(),
        updated_at_ms: 4300,
        result_key: "different".into(),
        ..result
    });
    engine.insert_session(rec).unwrap();
    let settled = handle.chat_history_window(&poll);
    let info = &settled.child_activity["w-95"];
    assert_eq!(info.ended_ms, Some(4200));
    assert_eq!(info.conclusion.as_deref(), Some("Three routes found"));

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

fn make_verif(report_id: &str, artifact_path: &str, ok: bool) -> ChatLine {
    ChatLine::Verification {
        report_id: report_id.into(),
        artifact_path: artifact_path.into(),
        artifact_hash: format!("hash-{report_id}"),
        ok,
        issues: Vec::new(),
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    }
}

fn make_worker_live(
    root_id: &str,
    lines: Vec<ChatLine>,
    card_receipts: BTreeMap<String, String>,
) -> LiveSessionState {
    LiveSessionState {
        projection: ChatProjection::from_lines(lines),
        title: "worker".into(),
        titled: true,
        pinned: false,
        archived: false,
        auto_title_pending: false,
        auto_title_in_flight: false,
        auto_title_attempts: 0,
        title_signal: flowy_agent_core::types::CancelToken::new(),
        status: TurnStatus::Completed,
        updated_at: 2_000,
        turn_started_at: None,
        workspace: None,
        origin: SessionOrigin::Home,
        session_workspace: None,
        heartbeat: None,
        role: SessionRole::Worker,
        root_session_id: Some(root_id.into()),
        access_mode: WorkAccessMode::ReadOnly,
        active_turn_is_internal: false,
        active_turn_prev_status: None,
        card_receipts,
        active_dispatch_receipt_id: None,
        last_route_key: None,
        matter_id: None,
        created_in_service_epoch: None,
    }
}

#[test]
fn r1_r2_index_soundness_and_incremental_finish_tool_call() {
    fn with_proj(
        h: &AgentHandle,
        sid: &str,
        f: impl FnOnce(&mut ChatProjection),
    ) {
        f(&mut lock(&h.inner.state.live).get_mut(sid).unwrap().projection);
    }
    let (handle, root) =
        seed_router_handle("r1r2", "r-r1", 5, false, None, None);
    let _ = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Latest,
        5,
    ));

    // (a) In-place `bind_committed_assistant_message_ids` + append in same gap.
    with_proj(&handle, "r-r1", |proj| {
        proj.push_user_with_submission("new q", Some("u-bound".into()), None);
        proj.apply_text("committed reply");
        proj.flush();
    });
    let _ = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Latest,
        5,
    ));
    let commit_msgs = vec![
        Message {
            id: "u-bound".into(),
            role: Role::User,
            content: vec![ContentBlock::text("new q")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "a-bound".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("committed reply")],
            source: MessageSource::Model {
                provider: "mock".into(),
                model: "mock".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ];
    with_proj(&handle, "r-r1", |proj| {
        proj.bind_committed_assistant_message_ids(&commit_msgs);
        // Push 3 extra lines so the mutated row is older than the 2-line tail fp.
        proj.push_user_with_submission("later q", Some("u-later".into()), None);
        proj.push_tool_call("read_file", "x.md", "c-x");
        proj.finish_tool_call("c-x", "ok", false);
    });
    let found = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::Assistant),
            id: "a-bound".into(),
        }),
        2,
    ));
    assert_eq!(found.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(found.stats.index_rebuilt);

    // (b) In-place `push_file_change` fold + append bumps summary_revision.
    let w_before_fc = {
        let mut live = lock(&handle.inner.state.live);
        let proj = &mut live.get_mut("r-r1").unwrap().projection;
        proj.push_file_change("out/a.md", FileChangeKind::Add, 2, 0, false);
        drop(live);
        handle.chat_history_window(&req(
            "r-r1",
            ChatHistoryDirection::Latest,
            5,
        ))
    };
    let prev_sum_rev = w_before_fc.summary.as_ref().unwrap().revision;
    with_proj(&handle, "r-r1", |proj| {
        proj.push_file_change("out/a.md", FileChangeKind::Update, 5, 1, false);
        // Push 3 non-summary rows so only the in-place fold can bump summary_revision.
        proj.apply_text("done");
        proj.flush();
        proj.apply_text("more");
        proj.flush();
        proj.apply_text("tail");
        proj.flush();
    });
    let mut r_fc = req("r-r1", ChatHistoryDirection::Latest, 5);
    r_fc.known_summary_revision = Some(prev_sum_rev);
    let w_after_fc = handle.chat_history_window(&r_fc);
    assert!(w_after_fc.summary.is_some());

    // (c) Same-slot verification replacement refreshes `report_last_line`.
    with_proj(&handle, "r-r1", |proj| {
        proj.lines.push(make_verif("rep-old", "out/v.md", false));
    });
    let _ = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Latest,
        5,
    ));
    with_proj(&handle, "r-r1", |proj| {
        *proj.lines.last_mut().unwrap() =
            make_verif("rep-new", "out/v.md", true);
    });
    assert_eq!(
        handle
            .chat_history_window(&req(
                "r-r1",
                ChatHistoryDirection::Around(ChatHistoryAnchor::Verification {
                    report_id: "rep-new".into(),
                    artifact_path: String::new(),
                }),
                2,
            ))
            .outcome,
        ChatHistoryWindowOutcome::Loaded
    );
    assert_eq!(
        handle
            .chat_history_window(&req(
                "r-r1",
                ChatHistoryDirection::Around(ChatHistoryAnchor::Verification {
                    report_id: "rep-old".into(),
                    artifact_path: String::new(),
                }),
                2,
            ))
            .outcome,
        ChatHistoryWindowOutcome::TargetMissing
    );

    // (d) Equal-length `pop` + `mark_structural_mutation` + `push` removes old artifact.
    with_proj(&handle, "r-r1", |proj| {
        proj.lines.push(ChatLine::Artifact {
            artifact_id: "art-popped".into(),
        });
    });
    assert!(handle.session_contains_artifact("r-r1", "art-popped"));
    with_proj(&handle, "r-r1", |proj| {
        proj.lines.pop();
        proj.mark_structural_mutation();
        proj.lines.push(ChatLine::Status {
            text: "chat.status_stopped".into(),
        });
    });
    assert!(!handle.session_contains_artifact("r-r1", "art-popped"));

    // (e) Prefix Assistant + first User appended in one batch counts prefix reply.
    {
        let mut live = lock(&handle.inner.state.live);
        live.get_mut("r-r1").unwrap().projection = ChatProjection::new();
    }
    let _ = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Latest,
        5,
    ));
    with_proj(&handle, "r-r1", |proj| {
        proj.apply_text("prefix greeting");
        proj.flush();
        proj.push_user_with_submission("first", Some("u-0".into()), None);
    });
    let w_prefix = handle.chat_history_window(&req(
        "r-r1",
        ChatHistoryDirection::Latest,
        5,
    ));
    assert_eq!(w_prefix.global_reply_count, 1);

    // R2: `finish_tool_call` on a 500-turn session must stay incremental (`!index_rebuilt`).
    let (big, big_root) =
        seed_router_handle("r2big", "r-big", 500, false, None, None);
    let _ = big.chat_history_window(&req(
        "r-big",
        ChatHistoryDirection::Latest,
        20,
    ));
    {
        let mut live = lock(&big.inner.state.live);
        live.get_mut("r-big").unwrap().projection.push_tool_call(
            "read_file",
            "doc.md",
            "c-live",
        );
    }
    let w_start = big.chat_history_window(&req(
        "r-big",
        ChatHistoryDirection::Latest,
        20,
    ));
    assert!(!w_start.stats.index_rebuilt);
    assert_eq!(w_start.global_running_tools, 1);
    {
        let mut live = lock(&big.inner.state.live);
        live.get_mut("r-big")
            .unwrap()
            .projection
            .finish_tool_call("c-live", "done", false);
    }
    let w_end = big.chat_history_window(&req(
        "r-big",
        ChatHistoryDirection::Latest,
        20,
    ));
    assert!(
        !w_end.stats.index_rebuilt,
        "finish_tool_call triggered full O(N) rebuild"
    );
    assert_eq!(w_end.global_running_tools, 0);

    drop(big);
    drop(handle);
    let _ = std::fs::remove_dir_all(big_root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn r3_r8_r9_r10_path_lookup_qsum_window_bounds_and_cache() {
    let (handle, root) =
        seed_router_handle("r38910", "r-x", 35, false, None, None);
    let engine = lock(&handle.inner.engine).clone().unwrap();

    // Inject base verifications at turns 2, 10, 30 and dispatches at turns 20 & 30.
    let mut rebuilt = Vec::new();
    for t in 0..35_usize {
        rebuilt.extend(make_turn_lines(t, false, false, None));
        if t == 2 {
            rebuilt.push(make_verif("rep-1", "out/spec.md", true));
            rebuilt.push(make_verif("rep-dup", "out/dup.md", true));
        } else if t == 10 {
            rebuilt.push(make_verif("rep-2", "out/spec.md", true));
        } else if t == 20 {
            rebuilt.push(ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "w-20".into(),
                call_id: "dc-20".into(),
                running: false,
            });
            rebuilt.push(ChatLine::ToolResult {
                call_id: String::new(),
                text: json!({"work_id":"w-20","receipt_id":"rc-20"})
                    .to_string(),
                is_error: false,
            });
        } else if t == 30 {
            rebuilt.push(make_verif("rep-dup", "out/dup.md", true));
            rebuilt.push(ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "w-30".into(),
                call_id: "dc-30".into(),
                running: false,
            });
            rebuilt.push(ChatLine::ToolResult {
                call_id: String::new(),
                text: json!({"work_id":"w-30","receipt_id":"rc-30"})
                    .to_string(),
                is_error: false,
            });
        }
    }
    lock(&handle.inner.state.live)
        .get_mut("r-x")
        .unwrap()
        .projection = ChatProjection::from_lines(rebuilt);

    let mut rec = engine.session("r-x").unwrap();
    rec.question_results.push(QuestionResultRecord {
        result_key: "k1".into(),
        origin_message_id: Some("u-000004".into()),
        worker_id: "w-4".into(),
        body: "part 1".into(),
        delivered_to_chat: true,
        artifact_ids: vec!["art-uncommitted".into()],
        ..QuestionResultRecord::default()
    });
    engine.insert_session(rec).unwrap();

    for wid in ["w-20", "w-30", "w-unanchored"] {
        engine
            .insert_session(SessionRecord {
                id: wid.into(),
                role: SessionRole::Worker,
                root_session_id: Some("r-x".into()),
                active_task_version: Some(1),
                ..SessionRecord::default()
            })
            .unwrap();
    }
    let mut r20 = BTreeMap::new();
    r20.insert(artifact_receipt_key("art-child-20"), "rc-20".into());
    lock(&handle.inner.state.live).insert(
        "w-20".into(),
        make_worker_live(
            "r-x",
            vec![
                make_verif("rep-1", "out/spec.md", false),
                ChatLine::Artifact {
                    artifact_id: "art-child-20".into(),
                },
            ],
            r20,
        ),
    );
    lock(&handle.inner.state.live).insert(
        "w-30".into(),
        make_worker_live(
            "r-x",
            vec![make_verif("rep-dup", "out/dup.md", false)],
            BTreeMap::new(),
        ),
    );
    lock(&handle.inner.state.live).insert(
        "w-unanchored".into(),
        make_worker_live(
            "r-x",
            vec![ChatLine::Artifact {
                artifact_id: "art-orphan".into(),
            }],
            BTreeMap::new(),
        ),
    );

    // R3: empty `report_id` resolves base verification with non-empty `report_id` by path.
    let by_path = handle.chat_history_window(&req(
        "r-x",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Verification {
            report_id: String::new(),
            artifact_path: "out/spec.md".into(),
        }),
        4,
    ));
    assert_eq!(by_path.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(by_path.first_turn_index <= 10 && 10 < by_path.end_turn_index);

    // R8: `Message { kind: Some(Artifact) }` finds child artifact; `qsum:` finds grouped QR.
    let by_child_art = handle.chat_history_window(&req(
        "r-x",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::Artifact),
            id: "art-child-20".into(),
        }),
        4,
    ));
    assert_eq!(by_child_art.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(
        by_child_art.first_turn_index <= 20 && 20 < by_child_art.end_turn_index
    );
    let by_qsum = handle.chat_history_window(&req(
        "r-x",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::Assistant),
            id: "qsum:k1+k2:v2".into(),
        }),
        4,
    ));
    assert_eq!(by_qsum.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(by_qsum.first_turn_index <= 4 && 4 < by_qsum.end_turn_index);

    // R9a: window `0..15` must NOT let turn-30 child `rep-dup` overwrite turn-2 `rep-dup`.
    let early = handle.chat_history_window(&req(
        "r-x",
        ChatHistoryDirection::Range {
            first_turn: 0,
            end_turn: 15,
        },
        15,
    ));
    let dup_ok = early.history.rows.iter().find_map(|l| match l {
        ChatLine::Verification { report_id, ok, .. }
            if report_id == "rep-dup" =>
        {
            Some(*ok)
        }
        _ => None,
    });
    assert_eq!(
        dup_ok,
        Some(true),
        "off-window rep-dup overwrote turn-2 row"
    );

    // R9b: summary keeps overwritten `rep-1` before turn-10 `rep-2`.
    let sum_lines = &early.summary.as_ref().unwrap().lines;
    let (Some(p1), Some(p2)) = (
        sum_lines.iter().rposition(|l| {
            matches!(l, ChatLine::Verification { report_id, .. } if report_id == "rep-1")
        }),
        sum_lines.iter().rposition(|l| {
            matches!(l, ChatLine::Verification { report_id, .. } if report_id == "rep-2")
        }),
    ) else {
        panic!("expected both rep-1 and rep-2 in sparse summary: {sum_lines:?}");
    };
    assert!(p1 < p2, "overwritten rep-1 ({p1}) moved after rep-2 ({p2})");

    // R9c: `session_contains_artifact` rejects uncommitted QR and unanchored child artifacts.
    assert!(handle.session_contains_artifact("r-x", "art-child-20"));
    assert!(!handle.session_contains_artifact("r-x", "art-uncommitted"));
    assert!(!handle.session_contains_artifact("r-x", "art-orphan"));

    // R10: `root_session_id` returns router without cloning; steady-state caches meta & child_works.
    assert_eq!(handle.root_session_id("w-20"), "r-x");
    let mut steady_req = req("r-x", ChatHistoryDirection::Latest, 10);
    let w1 = handle.chat_history_window(&steady_req);
    steady_req.known_revision = Some(w1.revision);
    steady_req.known_summary_revision = w1.summary.as_ref().map(|s| s.revision);
    let w2 = handle.chat_history_window(&steady_req);
    assert_eq!(w2.outcome, ChatHistoryWindowOutcome::Unchanged);
    assert_eq!(w2.stats.full_session_clones, 0);
    let (has_meta, has_cw) = lock(&handle.inner.state.window_cache)
        .entries
        .get("r-x")
        .map(|entry| {
            (entry.router_meta.is_some(), entry.child_works_fp.is_some())
        })
        .expect("cached entry");
    assert!(has_meta && has_cw);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn r9_r10_round2_in_place_summary_paste_dedup_and_cache_invalidation() {
    use flowy_agent_core::{BranchHeartbeat, DeliveryCommit};

    use super::project::SummaryCardOp;
    use crate::artifact_store::{ArtifactStore, PrepareArtifact};
    use crate::handle::chat_projection::verification_dedup_key;

    // R9-2: prefix & same-turn verification overwrites stay strictly in place;
    // unanchored tail inserts remain at the end.
    let base = vec![
        (None, make_verif("rep-pre", "out/p.md", true)),
        (Some(0), make_verif("rep-1", "out/a.md", true)),
        (Some(0), make_verif("rep-2", "out/a.md", true)),
    ];
    let ops = vec![
        SummaryCardOp::ReplaceBaseVerification {
            dedup_key: verification_dedup_key("rep-pre", "out/p.md"),
            turn: None,
            line: make_verif("rep-pre", "out/p.md", false),
        },
        SummaryCardOp::ReplaceBaseVerification {
            dedup_key: verification_dedup_key("rep-1", "out/a.md"),
            turn: Some(0),
            line: make_verif("rep-1", "out/a.md", false),
        },
        SummaryCardOp::Insert {
            turn: None,
            line: ChatLine::Artifact {
                artifact_id: "tail-paste".into(),
            },
        },
    ];
    let merged = build_sparse_summary_lines(base, ops);
    assert_eq!(merged.len(), 5);
    assert!(matches!(
        &merged[0],
        ChatLine::Verification { report_id, ok: false, .. } if report_id == "rep-pre"
    ));
    assert!(matches!(&merged[1], ChatLine::User { .. }));
    assert!(matches!(
        &merged[2],
        ChatLine::Verification { report_id, ok: false, .. } if report_id == "rep-1"
    ));
    assert!(matches!(
        &merged[3],
        ChatLine::Verification { report_id, ok: true, .. } if report_id == "rep-2"
    ));
    assert!(matches!(
        &merged[4],
        ChatLine::Artifact { artifact_id } if artifact_id == "tail-paste"
    ));

    // Seed router + real ArtifactStore + child worker for R3-advisory, R9-1, R10-1..4.
    let (handle, root) =
        seed_router_handle("r910r2", "r-c", 20, false, None, None);
    let store = handle
        .inner
        .state
        .artifact_store
        .get_or_init(|| ArtifactStore::open(root.join("artifacts")).unwrap())
        .clone();
    let out_dir = root.join("outputs");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("doc.txt"), b"hello artifact").unwrap();
    let receipt = store
        .prepare(PrepareArtifact {
            source_root: out_dir,
            relative_path: "doc.txt".into(),
            source_relative_path: "outputs/doc.txt".into(),
            conversation_import: false,
            session_id: "r-c".into(),
            submission_id: "sub-1".into(),
            tool_call_id: "tc-1".into(),
            delivery_key: "doc".into(),
            display_name: Some("doc.txt".into()),
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let aid = receipt.artifact_id;
    let commit = DeliveryCommit {
        session_id: "r-c".into(),
        submission_id: "sub-1".into(),
        artifact_ids: vec![aid.clone()],
        completed_successfully: true,
        committed_at_ms: 1_000,
        origin: SessionOrigin::Home,
        origin_title_snapshot: String::new(),
        dependency: None,
    };
    store
        .recover_commits(std::slice::from_ref(&commit))
        .unwrap();

    // R3 advisory: older unkeyed + newer keyed verification on same path resolves to newer turn.
    let mut rebuilt = Vec::new();
    for t in 0..20_usize {
        rebuilt.extend(make_turn_lines(t, false, false, None));
        if t == 1 {
            rebuilt.push(make_verif("", "out/same.md", true));
        } else if t == 14 {
            rebuilt.push(make_verif("rep-14", "out/same.md", true));
        }
    }
    lock(&handle.inner.state.live)
        .get_mut("r-c")
        .unwrap()
        .projection = ChatProjection::from_lines(rebuilt);
    let path_hit = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Around(ChatHistoryAnchor::Verification {
            report_id: String::new(),
            artifact_path: "out/same.md".into(),
        }),
        2,
    ));
    assert_eq!(path_hit.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(path_hit.first_turn_index <= 14 && 14 < path_hit.end_turn_index);

    // R9-1: off-window `paste:` QR suppresses later in-window non-paste QR even when `need_summary == false`.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let mut rec = engine.session("r-c").unwrap();
    rec.question_results.push(QuestionResultRecord {
        result_key: "paste:early".into(),
        origin_message_id: Some("u-000002".into()),
        worker_id: "paste:early".into(),
        body: "pasted".into(),
        delivered_to_chat: true,
        artifact_ids: vec![aid.clone()],
        ..QuestionResultRecord::default()
    });
    rec.question_results.push(QuestionResultRecord {
        result_key: "rk-late".into(),
        origin_message_id: Some("u-000018".into()),
        worker_id: "w-c".into(),
        body: "late".into(),
        delivered_to_chat: true,
        artifact_ids: vec![aid.clone()],
        ..QuestionResultRecord::default()
    });
    engine.insert_session(rec).unwrap();
    engine
        .insert_session(SessionRecord {
            id: "w-c".into(),
            role: SessionRole::Worker,
            root_session_id: Some("r-c".into()),
            active_task_version: Some(1),
            ..SessionRecord::default()
        })
        .unwrap();
    lock(&handle.inner.state.live).insert(
        "w-c".into(),
        make_worker_live(
            "r-c",
            vec![make_verif("rep-w", "out/w.md", true)],
            BTreeMap::new(),
        ),
    );

    let first = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Range {
            first_turn: 15,
            end_turn: 20,
        },
        5,
    ));
    let first_summary = first.summary.as_ref().unwrap();
    assert!(
        first_summary.lines.iter().any(
            |l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &aid)
        ),
        "first.summary should contain the committed off-window artifact"
    );
    let sum_rev = first_summary.revision;
    let mut no_sum = req(
        "r-c",
        ChatHistoryDirection::Range {
            first_turn: 15,
            end_turn: 20,
        },
        5,
    );
    no_sum.known_summary_revision = Some(sum_rev);
    let second = handle.chat_history_window(&no_sum);
    assert_eq!(second.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(second.summary.is_none());
    let count_with = first
        .history
        .rows
        .iter()
        .filter(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &aid))
        .count();
    let count_without = second
        .history
        .rows
        .iter()
        .filter(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &aid))
        .count();
    assert_eq!(count_with, 0);
    assert_eq!(
        count_without, 0,
        "off-window paste QR failed to suppress in-window duplicate"
    );

    // R10-4a: updating `summary_body` without touching `router.updated_at` must invalidate cache.
    let mut poll = req("r-c", ChatHistoryDirection::Latest, 5);
    let base_w = handle.chat_history_window(&poll);
    poll.known_revision = Some(base_w.revision);
    poll.known_summary_revision = base_w.summary.as_ref().map(|s| s.revision);
    let mut r_mut = engine.session("r-c").unwrap();
    r_mut.question_results[1].summary_body = Some("Grouped conclusion".into());
    engine.insert_session(r_mut).unwrap();
    let after_sum = handle.chat_history_window(&poll);
    assert_eq!(after_sum.outcome, ChatHistoryWindowOutcome::Loaded);

    // R10-2: adding a new child `delivery_commit` refreshes `child_artifact_ids` without router edit.
    let mut w_rec = engine.session("w-c").unwrap();
    w_rec.delivery_commits.push(commit);
    engine.insert_session(w_rec).unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    let (cached_aids, fp_before_trash, lines_fp_before) =
        lock(&handle.inner.state.window_cache)
            .entries
            .get("r-c")
            .map(|e| {
                (
                    e.child_artifact_ids.clone(),
                    e.child_works_fp,
                    e.child_lines_fp,
                )
            })
            .unwrap();
    assert!(cached_aids.contains(&aid));

    // R10-1: trashing artifact updates `artifacts/preferences.json` and invalidates `child_works_fp`.
    store.trash(&aid).unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    let fp_after_trash = lock(&handle.inner.state.window_cache)
        .entries
        .get("r-c")
        .and_then(|e| e.child_works_fp);
    assert!(fp_after_trash.is_some());
    assert_ne!(fp_before_trash, fp_after_trash);

    // R10-4b/c: polling with `known_revision` + `known_summary_revision` must
    // return `Loaded` when child verification `semantic_hint` (same `ok`),
    // `card_receipts`, `heartbeat.current_action`, or same-len `pending_cards` change.
    let mut rev_poll = req("r-c", ChatHistoryDirection::Latest, 5);
    let snap0 = handle.chat_history_window(&rev_poll);
    let mut cur_rev = snap0.revision;
    let mut cur_sum = snap0.summary.as_ref().map(|s| s.revision);
    let mut updated_verif = make_verif("rep-w", "out/w.md", true);
    if let ChatLine::Verification { semantic_hint, .. } = &mut updated_verif {
        *semantic_hint = Some("updated hint".into());
    }
    lock(&handle.inner.state.live)
        .get_mut("w-c")
        .unwrap()
        .projection = ChatProjection::from_lines(vec![updated_verif]);
    rev_poll.known_revision = Some(cur_rev);
    rev_poll.known_summary_revision = cur_sum;
    let snap_hint = handle.chat_history_window(&rev_poll);
    assert_eq!(snap_hint.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(snap_hint.summary.is_some());
    cur_rev = snap_hint.revision;
    cur_sum = snap_hint.summary.as_ref().map(|s| s.revision);
    let (fp_after_replace, lines_fp_after) =
        lock(&handle.inner.state.window_cache)
            .entries
            .get("r-c")
            .map(|e| (e.child_works_fp, e.child_lines_fp))
            .unwrap();
    assert!(fp_after_replace.is_some());
    assert!(lines_fp_after.is_some());
    assert_ne!(fp_after_trash, fp_after_replace);
    assert_ne!(lines_fp_before, lines_fp_after);

    lock(&handle.inner.state.live)
        .get_mut("w-c")
        .unwrap()
        .card_receipts
        .insert("rep:rep-w".into(), "u-000018".into());
    rev_poll.known_revision = Some(cur_rev);
    rev_poll.known_summary_revision = cur_sum;
    let snap_rcpt = handle.chat_history_window(&rev_poll);
    assert_eq!(snap_rcpt.outcome, ChatHistoryWindowOutcome::Loaded);
    cur_rev = snap_rcpt.revision;
    if let Some(s) = &snap_rcpt.summary {
        cur_sum = Some(s.revision);
    }

    lock(&handle.inner.state.live)
        .get_mut("w-c")
        .unwrap()
        .heartbeat = Some(BranchHeartbeat {
        current_action: "Writing report".into(),
        ..BranchHeartbeat::default()
    });
    rev_poll.known_revision = Some(cur_rev);
    rev_poll.known_summary_revision = cur_sum;
    let snap_hb = handle.chat_history_window(&rev_poll);
    assert_eq!(snap_hb.outcome, ChatHistoryWindowOutcome::Loaded);
    cur_rev = snap_hb.revision;

    let make_approval = |id: &str| PendingCard::ToolApproval {
        card_id: id.into(),
        created_at_ms: 1_000,
        tool_name: "write_file".into(),
        target_summary: format!("{id}.md"),
        args_hash: "h1".into(),
        risk_reason: "write".into(),
        command_preview: String::new(),
    };
    let mut w_card = engine.session("w-c").unwrap();
    w_card.pending_cards = vec![make_approval("card-a")];
    engine.insert_session(w_card).unwrap();
    rev_poll.known_revision = Some(cur_rev);
    rev_poll.known_summary_revision = cur_sum;
    let snap_ca = handle.chat_history_window(&rev_poll);
    assert_eq!(snap_ca.outcome, ChatHistoryWindowOutcome::Loaded);
    cur_rev = snap_ca.revision;

    let mut w_card_b = engine.session("w-c").unwrap();
    w_card_b.pending_cards = vec![make_approval("card-b")];
    engine.insert_session(w_card_b).unwrap();
    rev_poll.known_revision = Some(cur_rev);
    rev_poll.known_summary_revision = cur_sum;
    let snap_cb = handle.chat_history_window(&rev_poll);
    assert_eq!(snap_cb.outcome, ChatHistoryWindowOutcome::Loaded);

    // R10-3: unleased/expired stays `None`; active lease records expiry; I/O error fails closed.
    let next_exp_before = lock(&handle.inner.state.window_cache)
        .entries
        .get("r-c")
        .and_then(|e| e.child_works_next_expiry_ms);
    assert_eq!(next_exp_before, None);
    let q = AcceptanceQueue::new(root.clone());
    let now = now_ms();
    let expired_acc = q
        .accept_with_target(
            Some("w-c"),
            "work",
            true,
            None,
            None,
            now.saturating_sub(60_000),
        )
        .unwrap();
    let _ = q
        .take(&expired_acc.id, "att-exp", now.saturating_sub(60_000), 1)
        .unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    assert_eq!(
        lock(&handle.inner.state.window_cache)
            .entries
            .get("r-c")
            .and_then(|e| e.child_works_next_expiry_ms),
        None
    );

    let acc = q
        .accept_with_target(Some("w-c"), "work", true, None, None, now)
        .unwrap();
    let leased = q.take(&acc.id, "att-1", now, 60_000).unwrap().unwrap();
    let expected_exp = leased.lease.unwrap().expires_at_ms;
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    let (fp_leased, next_exp) = lock(&handle.inner.state.window_cache)
        .entries
        .get("r-c")
        .map(|e| (e.child_works_fp, e.child_works_next_expiry_ms))
        .unwrap();
    assert!(fp_leased.is_some());
    assert_eq!(next_exp, Some(expected_exp));
    assert_eq!(
        earliest_child_lease_expiry_ms(
            &root,
            &["w-c".to_owned()],
            expected_exp
        )
        .unwrap(),
        None
    );

    // R10-1 negative validator: drive prefix, NTFS ADS, reserved device names, traversal.
    for bad in ["C:secret", "a:stream", "CON", "NUL", ".."] {
        assert!(!is_safe_artifact_segment(bad), "should reject {bad}");
    }
    let mut w_bad = engine.session("w-c").unwrap();
    w_bad.delivery_commits.push(DeliveryCommit {
        session_id: "w-c".into(),
        submission_id: "sub-bad".into(),
        artifact_ids: vec!["C:secret".into()],
        completed_successfully: true,
        committed_at_ms: 2_000,
        origin: SessionOrigin::Home,
        origin_title_snapshot: String::new(),
        dependency: None,
    });
    engine.insert_session(w_bad).unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    assert_eq!(
        lock(&handle.inner.state.window_cache)
            .entries
            .get("r-c")
            .and_then(|e| e.child_works_fp),
        None
    );
    let mut w_clean = engine.session("w-c").unwrap();
    w_clean.delivery_commits.pop();
    engine.insert_session(w_clean).unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    assert!(
        lock(&handle.inner.state.window_cache)
            .entries
            .get("r-c")
            .and_then(|e| e.child_works_fp)
            .is_some()
    );

    // R10-3 fail-closed: I/O error reading AcceptanceQueue clears `child_works_fp` and expiry.
    crate::handle::open_existing_test_runtime_db(&root)
        .execute_batch("DROP TABLE receipt_snapshots")
        .unwrap();
    assert!(
        earliest_child_lease_expiry_ms(&root, &["w-c".to_owned()], now)
            .is_err()
    );
    // PR2 tracks SQLite receipt mutations via `runtime_revisions.visible_revision`,
    // which a raw `DROP TABLE receipt_snapshots` does not advance; bump child
    // metadata so the next window read misses cache and exercises the fail-closed path.
    let mut w_refresh = engine.session("w-c").unwrap();
    w_refresh.updated_at = w_refresh.updated_at.saturating_add(1);
    engine.insert_session(w_refresh).unwrap();
    let _ = handle.chat_history_window(&req(
        "r-c",
        ChatHistoryDirection::Latest,
        5,
    ));
    let (fp_err, exp_err) = lock(&handle.inner.state.window_cache)
        .entries
        .get("r-c")
        .map(|e| (e.child_works_fp, e.child_works_next_expiry_ms))
        .unwrap();
    assert_eq!(fp_err, None);
    assert_eq!(exp_err, None);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn earliest_child_lease_expiry_ignores_cancelled_and_completed_history() {
    let root = temp_root("lease-active-only");
    let queue = AcceptanceQueue::new(root.clone());
    let now = 10_000_u64;

    for i in 0..30_u64 {
        let noise = queue.accept(None, "cancelled history", 1 + i).unwrap();
        assert!(queue.cancel(&noise.id, 1 + i).unwrap());
    }
    let done = queue.accept_strict("w-1", "done", None, now).unwrap();
    queue.take(&done.id, "att-done", now, 500).unwrap().unwrap();
    assert!(queue.complete(&done.id, "att-done", now).unwrap());

    let cancelled = queue.accept_strict("w-1", "cancelled", None, now).unwrap();
    assert!(queue.cancel(&cancelled.id, now).unwrap());

    let c1 = queue.accept_strict("w-1", "running 1", None, now).unwrap();
    queue.take(&c1.id, "att-1", now, 5_000).unwrap().unwrap();

    let c2 = queue.accept_strict("w-2", "running 2", None, now).unwrap();
    queue.take(&c2.id, "att-2", now, 2_000).unwrap().unwrap();

    let other = queue.accept_strict("w-other", "other", None, now).unwrap();
    queue
        .take(&other.id, "att-other", now, 1_000)
        .unwrap()
        .unwrap();

    assert_eq!(
        earliest_child_lease_expiry_ms(
            &root,
            &["w-1".to_owned(), "w-2".to_owned()],
            now,
        )
        .unwrap(),
        Some(now + 2_000)
    );

    let _ = std::fs::remove_dir_all(root);
}
