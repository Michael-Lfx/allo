//! Permanent native GPUI regression suite for H1 long-chat pagination,
//! reading anchor stability, global turn badge isolation, async cancellation
//! barriers, heavy-resource recycling, and outbound request equivalence
//! (`H-02`, `H-03`, `H-04`, `H-05`, `H-06`, `H-07`).

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use flowy_agent::{
    AttachmentReference, ChatHistory, ChatHistoryDirection, ChatHistoryWindow,
    ChatHistoryWindowOutcome, ChatHistoryWindowRequest, ChatLine, LlmConfig,
    PromptSubmission, ServiceRouteDescriptor, SessionRouteStatus, TurnStatus,
    sha256_bytes,
};
use flowy_memory::{
    CreateItemInput, ForgetItemInput, ManageScope, MemoryCategory,
    MemoryService, SELF_SUBJECT_ID, ScopedReadOutcome,
};
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, px, size};
use serde_json::{Value, json};

use super::super::*;
use super::dialogue_memory_preview::{block_on_memory, wait_until};
use crate::feed::{HistoryPageKind, HistoryPageRequest};

struct GateState<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

#[derive(Clone)]
struct AsyncGate<T>(Arc<Mutex<GateState<T>>>);

impl<T> AsyncGate<T> {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(GateState {
            value: None,
            waker: None,
        })))
    }

    fn resolve(&self, val: T) {
        let mut st = self.0.lock().unwrap();
        st.value = Some(val);
        if let Some(w) = st.waker.take() {
            w.wake();
        }
    }
}

impl<T> Future for AsyncGate<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<T> {
        let mut st = self.0.lock().unwrap();
        if let Some(v) = st.value.take() {
            Poll::Ready(v)
        } else {
            st.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn seed_sessions(
    root: &Path,
    specs: &[(&str, usize, bool)],
    active: Option<&str>,
) {
    let sess_dir = root.join("sessions");
    std::fs::create_dir_all(&sess_dir).unwrap();
    std::fs::write(
        sess_dir.join("manifest.json"),
        json!({
            "schema_version": 1,
            "min_reader_version": 1,
            "active": active,
        })
        .to_string(),
    )
    .unwrap();

    let mut ui_sessions = Vec::new();
    for (idx, &(sid, turns, with_early_extras)) in specs.iter().enumerate() {
        let mut messages = Vec::new();
        let mut lines = Vec::new();
        let mut pending_cards = Vec::new();
        let mut card_origins = BTreeMap::new();
        for t in 0..turns {
            let uid = format!("{sid}-u-{t:06}");
            let aid = format!("{sid}-a-{t:06}");
            let cid = format!("{sid}-c-{t:06}");
            messages.push(json!({
                "id": uid,
                "role": "user",
                "content": [{"type": "text", "text": format!("Prompt {sid} turn {t}")}],
                "source": {"kind": "user"},
            }));
            messages.push(json!({
                "id": aid,
                "role": "assistant",
                "content": [{"type": "text", "text": format!("Reply {sid} turn {t}")}],
                "source": {"kind": "model", "provider": "mock", "model": "mock"},
            }));
            lines.push(json!({
                "kind": "user",
                "text": format!("Prompt {sid} turn {t}"),
                "message_id": uid,
            }));
            lines.push(json!({
                "kind": "tool_call",
                "name": "read_file",
                "target": format!("f-{t}.md"),
                "call_id": cid,
                "running": false,
            }));
            lines.push(json!({
                "kind": "tool_result",
                "text": format!("ok-{t}"),
                "is_error": false,
            }));
            lines.push(json!({
                "kind": "assistant",
                "text": format!("Reply {sid} turn {t}"),
                "message_id": aid,
            }));
            if with_early_extras && t == 5 {
                lines.push(json!({
                    "kind": "file_changes",
                    "files": [{
                        "path": "early-deliverable.md",
                        "change": "add",
                        "added": 10,
                        "removed": 0,
                        "binary": false,
                    }],
                }));
                lines.push(json!({
                    "kind": "verification",
                    "report_id": "rep-early-05",
                    "artifact_path": "early-fail.md",
                    "artifact_hash": "hash-early-05",
                    "ok": false,
                    "issues": [{"code": "formula_mismatch", "field": "A1"}],
                    "override_used": false,
                }));
            }
            if with_early_extras && t < 20 {
                let card_id = format!("card-early-{t:02}");
                card_origins.insert(card_id.clone(), uid);
                pending_cards.push(json!({
                    "kind": "disambiguation",
                    "card_id": card_id,
                    "created_at_ms": 100 + t as u64,
                    "prompt": format!("Choose {t}"),
                    "impact_boundary": "local",
                    "options": [{
                        "object_id": "opt-1",
                        "label": "A",
                        "kind": "record",
                        "extension": "md",
                        "anchor_summary": "A",
                    }],
                    "allow_multi": false,
                }));
            }
        }
        let rec = json!({
            "id": sid,
            "title": format!("Session {sid}"),
            "titled": true,
            "updated_at": 1_000 + idx as u64,
            "role": "router",
            "status": {"kind": "completed"},
            "messages": messages,
            "pending_cards": pending_cards,
            "card_origins": card_origins,
        });
        let entry = json!({
            "op": "snapshot",
            "schema_version": 1,
            "min_reader_version": 1,
            "record": rec,
        });
        std::fs::write(
            sess_dir.join(format!("{sid}.jsonl")),
            format!("{entry}\n"),
        )
        .unwrap();
        ui_sessions.push(json!({
            "id": sid,
            "title": format!("Session {sid}"),
            "titled": true,
            "updated_at": 1_000 + idx as u64,
            "role": "router",
            "status": {"kind": "completed"},
            "lines": lines,
        }));
    }
    std::fs::write(
        sess_dir.join("index.json"),
        json!({
            "schema_version": 1,
            "min_reader_version": 1,
            "active": active,
            "sessions": ui_sessions,
        })
        .to_string(),
    )
    .unwrap();
}

fn open_test_panel(
    cx: &TestAppContext,
    root: PathBuf,
    llm: LlmConfig,
) -> (Entity<StudioPanel>, gpui::VisualTestContext) {
    let (panel, mut vcx) = crate::test_support::open_sized_window(
        cx,
        1240.,
        820.,
        move |w, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            let mut cfg = crate::test_support::test_studio_config(root);
            cfg.llm = llm;
            let mut p = StudioPanel::new(cfg, ui, w, cx);
            p.cloud_ready = true;
            p
        },
    );
    vcx.simulate_resize(size(px(1240.), px(820.)));
    let deadline = Instant::now() + Duration::from_secs(30);
    while panel.read_with(&vcx, |p, _| p.agent.is_initializing()) {
        assert!(Instant::now() < deadline, "agent init timeout");
        std::thread::sleep(Duration::from_millis(5));
    }
    panel.update(&mut vcx, |p, cx| {
        let updates = p.agent.drain_updates();
        if !updates.is_empty() {
            p.process_agent_updates(updates, cx);
        }
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    (panel, vcx)
}

#[gpui::test]
fn h02_prepend_fold_resize_eviction_and_unread_preserve_anchor(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h02-anchor");
    seed_sessions(&root, &[("s-a", 80, false)], Some("s-a"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    panel.update(&mut vcx, |p, cx| p.open_session("s-a", cx));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.history_window.first_turn, 60);
        assert_eq!(p.history_window.end_turn, 80);
        assert!(p.history_window.has_older);
        assert!(!p.history_window.has_newer);
        assert!(p.feed.read(cx).test_lines().len() <= 80);
    });

    // Expand fold on turn 70 and anchor viewport at turn 70 (+12px).
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |feed, cx| {
            let u70_ix = feed
                .test_lines()
                .iter()
                .position(|l| matches!(l, ChatLine::User { message_id: Some(id), .. } if id == "s-a-u-000070"))
                .expect("u70 present");
            let (fold_key, _) =
                feed.test_fold_after(u70_ix, 3).expect("u70 fold present");
            feed.test_set_turn_expanded(fold_key, true, cx);
            feed.set_historical_scroll_anchor(u70_ix, 12.0, cx);
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // Prepend older page (40..60 -> merged 40..80).
    let anchor = panel.read_with(&vcx, |p, _| {
        p.history_window.oldest_anchor.clone().unwrap()
    });
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LoadOlder { anchor },
            cx,
        );
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    panel.read_with(&vcx, |p, cx| {
        assert_eq!((p.history_window.first_turn, p.history_window.end_turn), (40, 80));
        let feed = p.feed.read(cx);
        assert_eq!(feed.reading_anchor_snapshot().unread_turns, 0);
        assert_eq!(
            feed.first_visible_stable_message_id().as_deref(),
            Some("s-a-u-000070")
        );
        let drift =
            (f32::from(feed.first_visible_offset().offset_in_item) - 12.0).abs();
        assert!(drift <= 1.0, "prepend drift {drift} > 1px");
        // Turn 70 fold must remain expanded after prepend!
        let u70_ix = feed
            .test_lines()
            .iter()
            .position(|l| matches!(l, ChatLine::User { message_id: Some(id), .. } if id == "s-a-u-000070"))
            .unwrap();
        let expanded = feed
            .test_fold_after(u70_ix, 3)
            .is_some_and(|(_, is_expanded)| is_expanded);
        assert!(expanded, "expanded fold collapsed after older-page prepend");
    });

    // Resize width -> anchor stays on u70.
    vcx.simulate_resize(size(px(900.), px(700.)));
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        let feed = p.feed.read(cx);
        assert_eq!(
            feed.first_visible_stable_message_id().as_deref(),
            Some("s-a-u-000070")
        );
    });

    // Two more older loads exceed retained cap (60) -> evicts farthest side,
    // strictly keeping total retained turns <= 60.
    for _ in 0..2 {
        let maybe_anchor = panel
            .read_with(&vcx, |p, _| p.history_window.oldest_anchor.clone());
        if let Some(a) = maybe_anchor {
            panel.update(&mut vcx, |p, cx| {
                p.feed.update(cx, |f, cx| {
                    f.set_historical_scroll_anchor(0, 0.0, cx);
                });
                super::super::history_paging::handle_history_page_request(
                    p,
                    HistoryPageRequest::LoadOlder { anchor: a },
                    cx,
                );
            });
            vcx.update(|w, cx| w.draw(cx).clear(cx));
        }
    }
    panel.read_with(&vcx, |p, _| {
        assert!(
            p.history_window.end_turn - p.history_window.first_turn <= 60,
            "retained turns exceeded cap: {}..{}",
            p.history_window.first_turn,
            p.history_window.end_turn
        );
    });

    // Jump back to latest -> resets to tail 60..80.
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, crate::feed::ChatFeed::jump_to_latest);
    });
    vcx.run_until_parked();
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            (60, 80)
        );
        assert!(!p.history_window.has_newer);
        assert!(p.feed.read(cx).reading_anchor_snapshot().follow_bottom);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn h03_last_twenty_turns_never_borrow_u0_badges_and_keep_global_deliverables(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h03-badges");
    seed_sessions(&root, &[("s-b", 100, true)], Some("s-b"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    panel.update(&mut vcx, |p, cx| p.open_session("s-b", cx));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    panel.read_with(&vcx, |p, cx| {
        let feed = p.feed.read(cx);
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            (80, 100)
        );
        let mut ords: Vec<usize> =
            feed.test_user_turn_ordinals().values().copied().collect();
        ords.sort_unstable();
        assert_eq!(ords, (80..100).collect::<Vec<_>>());
        // Turns 0..20 all have pending cards, yet NONE of 80..100 may inherit their badge!
        for (&row_ix, &turn_ix) in feed.test_user_turn_ordinals() {
            assert!(turn_ix >= 80);
            assert!(
                feed.test_turn_question_statuses().get(&turn_ix).is_none(),
                "turn {turn_ix} (row {row_ix}) wrongly inherited an early badge"
            );
        }
        // Global deliverables & failed verifications from off-page turn 5 stay visible!
        let all_items = feed.all_deliverable_items();
        assert!(
            all_items.as_ref().is_some_and(|items| items
                .iter()
                .any(|i| i.entry.path == "early-deliverable.md")),
            "off-page deliverable must remain in all_deliverable_items (got {all_items:?})"
        );
        assert!(
            feed.failed_verifications()
                .iter()
                .any(|f| f.report_id == "rep-early-05"),
            "off-page failed verification must remain in failed_verifications"
        );
        assert!(feed.has_trace_attention());
        // Sent prompt recall keeps 64 latest prompts (not just the 20 visible turns).
        assert_eq!(p.cached_sent_prompts.len(), 64);
        assert_eq!(
            p.cached_sent_prompts.first().map(String::as_str),
            Some("Prompt s-b turn 36")
        );
        assert_eq!(
            p.cached_sent_prompts.last().map(String::as_str),
            Some("Prompt s-b turn 99")
        );
    });

    // Missing artifact focus returns false without leaving the current window.
    let missing_focused =
        panel.update(&mut vcx, |p, cx| p.focus_artifact("art-missing", cx));
    assert!(!missing_focused);
    panel.read_with(&vcx, |p, _| {
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            (80, 100)
        );
    });

    // Off-page verification focus jumps directly to Around(turn 5).
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateVerification {
                report_id: "rep-early-05".into(),
                artifact_path: "early-fail.md".into(),
            },
            cx,
        );
    });
    panel.read_with(&vcx, |p, _| {
        assert!(
            5 >= p.history_window.first_turn && 5 < p.history_window.end_turn,
            "LocateVerification did not land on turn 5: {}..{}",
            p.history_window.first_turn,
            p.history_window.end_turn
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn h04_async_barriers_aba_out_of_order_retry_and_hundred_session_recycling(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h04-barriers");
    let mut specs_owned: Vec<String> =
        (0..100).map(|i| format!("s-{i:03}")).collect();
    let specs: Vec<(&str, usize, bool)> = specs_owned
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), if i < 2 { 80 } else { 25 }, false))
        .collect();
    seed_sessions(&root, &specs, Some("s-000"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    type RecordedPageCall = (
        HistoryPageKind,
        ChatHistoryWindowRequest,
        AsyncGate<Result<ChatHistoryWindow, &'static str>>,
    );
    let recorded: Arc<Mutex<Vec<RecordedPageCall>>> =
        Arc::new(Mutex::new(Vec::new()));
    let rec_clone = Arc::clone(&recorded);
    let bg = vcx.background_executor.clone();
    panel.update(&mut vcx, |p, _| {
        p.history_page_observer = Some(Arc::new(move |kind, req| {
            let gate = AsyncGate::new();
            rec_clone.lock().unwrap().push((kind, req, gate.clone()));
            bg.spawn(gate)
        }));
    });

    // 1. A -> B -> A: stale LoadOlder on s-000 must be dropped.
    panel.update(&mut vcx, |p, cx| p.open_session("s-000", cx));
    let anchor = panel.read_with(&vcx, |p, _| {
        p.history_window.oldest_anchor.clone().unwrap()
    });
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LoadOlder { anchor },
            cx,
        );
    });
    let (_, req_aba, gate_aba) = recorded.lock().unwrap().remove(0);
    let stale_win =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_aba));
    panel.update(&mut vcx, |p, cx| {
        p.open_session("s-001", cx);
        p.open_session("s-000", cx);
    });
    gate_aba.resolve(Ok(stale_win));
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, _| {
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            (60, 80),
            "stale A->B->A response overwrote active window"
        );
    });

    // 2. Out-of-order Around: jump 1 (turn 10) then jump 2 (turn 40);
    //    jump 2 completes first, late jump 1 must be discarded.
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateQuote {
                source_message_id: "s-000-u-000010".into(),
                return_anchor: None,
            },
            cx,
        );
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateQuote {
                source_message_id: "s-000-u-000040".into(),
                return_anchor: None,
            },
            cx,
        );
    });
    let (_, req_10, gate_10) = recorded.lock().unwrap().remove(0);
    let (_, req_40, gate_40) = recorded.lock().unwrap().remove(0);
    let win_10 =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_10));
    let win_40 =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_40));
    gate_40.resolve(Ok(win_40));
    vcx.run_until_parked();
    gate_10.resolve(Ok(win_10));
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, _| {
        assert!(
            40 >= p.history_window.first_turn && 40 < p.history_window.end_turn,
            "late out-of-order Around(10) overwrote Around(40): {}..{}",
            p.history_window.first_turn,
            p.history_window.end_turn
        );
    });

    // 3. Error preserves window and mounts retry banner; retry succeeds.
    let anchor_err = panel.read_with(&vcx, |p, _| {
        p.history_window.oldest_anchor.clone().unwrap()
    });
    let before_range = panel.read_with(&vcx, |p, _| {
        (p.history_window.first_turn, p.history_window.end_turn)
    });
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LoadOlder { anchor: anchor_err },
            cx,
        );
    });
    let (_, req_err, gate_err) = recorded.lock().unwrap().remove(0);
    gate_err.resolve(Err("simulated load failure"));
    vcx.run_until_parked();
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            before_range
        );
        assert!(p.feed.read(cx).test_window_error_older());
    });
    let retry_bounds = vcx
        .debug_bounds("chat-history-older-retry")
        .expect("retry banner mounted");
    vcx.simulate_click(retry_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    let (_, req_retry, gate_retry) = recorded.lock().unwrap().remove(0);
    let win_retry =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_retry));
    gate_retry.resolve(Ok(win_retry));
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, cx| {
        assert!(!p.feed.read(cx).test_window_error_older());
        assert!(
            p.history_window.first_turn < before_range.0,
            "retry did not load older turns: {}..{} vs {before_range:?}",
            p.history_window.first_turn,
            p.history_window.end_turn
        );
    });

    // 4. Disable observer, verify missing quote does not move viewport or steal focus.
    panel.update(&mut vcx, |p, _| {
        p.history_page_observer = None;
    });
    let sentinel = vcx.update(|_, cx| cx.focus_handle());
    vcx.update(|w, cx| sentinel.focus(w, cx));
    let _ = req_err;
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateQuote {
                source_message_id: "does-not-exist".into(),
                return_anchor: None,
            },
            cx,
        );
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );
    assert_eq!(vcx.update(|w, cx| w.focused(cx)), Some(sentinel));

    // 5. Cycle across all 100 sessions and verify heavy resources stay strictly bounded.
    for sid in &specs_owned {
        panel.update(&mut vcx, |p, cx| p.open_session(sid, cx));
    }
    panel.read_with(&vcx, |p, cx| {
        let (lines_n, focus_n, expanded_n, heights_n, states_n) =
            p.feed.read(cx).test_resource_counts();
        assert!(lines_n <= 80, "lines len {lines_n}");
        assert_eq!(focus_n, lines_n);
        assert!(expanded_n <= lines_n);
        assert!(heights_n <= lines_n);
        assert!(states_n <= 100);
    });
    specs_owned.clear();

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn h05_repeated_new_task_preserves_draft_and_anchor_without_empty_sessions(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h05-new-task");
    seed_sessions(&root, &[("s-a", 60, false)], Some("s-a"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    panel.update(&mut vcx, |p, cx| {
        p.open_session("s-a", cx);
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |f, cx| {
            let u50 = f
                .test_lines()
                .iter()
                .position(|l| matches!(l, ChatLine::User { message_id: Some(id), .. } if id == "s-a-u-000050"))
                .unwrap();
            f.set_historical_scroll_anchor(u50, 8.0, cx);
        });
        p.fill_prompt("原篇草稿不能丢", cx);
        p.new_task(cx);
        p.fill_prompt("新草稿保留", cx);
        p.new_task(cx);
        assert_eq!(p.prompt_text(cx), "新草稿保留");
        assert_eq!(p.agent.list_sessions().len(), 1);
    });
    panel.update(&mut vcx, |p, cx| p.open_session("s-a", cx));
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(super::visible_prompt(p, cx), "原篇草稿不能丢");
        assert!(
            50 >= p.history_window.first_turn && 50 < p.history_window.end_turn
        );
        assert_eq!(
            p.feed.read(cx).first_visible_stable_message_id().as_deref(),
            Some("s-a-u-000050")
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn h05_repeated_fold_current_section_preserves_draft_and_anchor_without_empty_sessions(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h05-fold-section");
    seed_sessions(&root, &[("s-a", 60, false)], Some("s-a"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    panel.update(&mut vcx, |p, cx| {
        p.set_host_owns_shell_top_bar(true, cx);
        p.open_session("s-a", cx);
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |f, cx| {
            let u50 = f
                .test_lines()
                .iter()
                .position(|l| {
                    matches!(
                        l,
                        ChatLine::User {
                            message_id: Some(id),
                            ..
                        } if id == "s-a-u-000050"
                    )
                })
                .unwrap();
            f.set_historical_scroll_anchor(u50, 8.0, cx);
        });
        p.fill_prompt("收起这段草稿不能丢", cx);
        let first = p
            .fold_current_section(cx)
            .expect("first fold_current_section succeeds");
        assert!(
            matches!(first, flowy_agent::FoldSectionOutcome::Folded { .. }),
            "first fold on 60-turn history must fold cleanly, got {first:?}"
        );
        let second = p
            .fold_current_section(cx)
            .expect("second fold_current_section stays idempotent");
        assert_eq!(second, flowy_agent::FoldSectionOutcome::EmptySection);
        assert_eq!(super::visible_prompt(p, cx), "收起这段草稿不能丢");
        assert_eq!(p.agent.list_sessions().len(), 1);
        assert_eq!(p.agent.fold_state("s-a").boundaries.len(), 1);
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(super::visible_prompt(p, cx), "收起这段草稿不能丢");
        assert_eq!(p.agent.list_sessions().len(), 1);
        let history = p.agent.chat_history();
        assert!(
            history.rows.iter().any(|l| {
                matches!(
                    l,
                    ChatLine::User {
                        message_id: Some(id),
                        ..
                    } if id == "s-a-u-000050"
                )
            }),
            "folding must never drop original historical turns"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn normalize_outbound_json(raw: &[u8]) -> Value {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(map) => {
                map.remove("id");
                map.remove("request_id");
                map.remove("timestamp");
                map.remove("created");
                map.remove("turn_id");
                map.remove("submission_id");
                for val in map.values_mut() {
                    strip(val);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    strip(item);
                }
            }
            _ => {}
        }
    }
    let mut v: Value = serde_json::from_slice(raw).expect("valid JSON request");
    strip(&mut v);
    v
}

#[gpui::test]
fn h06_outbound_request_identical_across_start_mid_tail_and_zero_paging_posts(
    cx: &TestAppContext,
) {
    let mut captured_bodies = Vec::new();
    for position in ["start", "mid", "tail"] {
        let root =
            crate::test_support::temp_test_path(&format!("h06-{position}"));
        seed_sessions(&root, &[("s-eq", 60, false)], Some("s-eq"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let count_c = Arc::clone(&count);
        let bodies_c = Arc::clone(&bodies);
        let _srv = std::thread::spawn(move || {
            if let Some(mut stream) = listener.incoming().flatten().next() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let mut buf = Vec::new();
                let mut tmp = [0_u8; 4096];
                let mut header_end = None;
                let mut content_len = 0_usize;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) =
                            buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines()
                        {
                            let lower = line.to_ascii_lowercase();
                            if let Some(v) =
                                lower.strip_prefix("content-length:")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_len
                    {
                        break;
                    }
                }
                let body =
                    header_end.map_or_else(Vec::new, |he| buf[he..].to_vec());
                bodies_c.lock().unwrap().push(body);
                count_c.fetch_add(1, Ordering::SeqCst);
                let sse = "data: {\"id\":\"r\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"done\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"r\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let base_url = format!("http://{addr}/v1");
        let llm = LlmConfig {
            api_key: Some("k".into()),
            base_url: base_url.clone(),
            model: "m".into(),
            provider: "openai".into(),
            ..LlmConfig::default()
        };
        let (panel, mut vcx) = open_test_panel(cx, root.clone(), llm);
        panel.update(&mut vcx, |p, cx| {
            let _ = p.agent.set_service_route(Some(ServiceRouteDescriptor {
                channel: "flowy_cloud".into(),
                issuer: "https://issuer.example.com".into(),
                service: "flowy".into(),
                endpoint: base_url,
                verified_subject: Some("u".into()),
                billing_identity: "jwt".into(),
                credential_ref_version: None,
            }));
            if let SessionRouteStatus::ConfirmationRequired {
                confirmation,
                ..
            } = p.agent.session_route_status("s-eq")
            {
                let _ = p.agent.confirm_session_route(&confirmation);
            }
            p.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "m".into(),
                name: "M".into(),
                ..Default::default()
            }]);
            p.open_session("s-eq", cx);
        });
        if position == "start" {
            panel.update(&mut vcx, |p, cx| {
                super::super::history_paging::handle_history_page_request(
                    p,
                    HistoryPageRequest::LocateQuote {
                        source_message_id: "s-eq-u-000002".into(),
                        return_anchor: None,
                    },
                    cx,
                );
            });
        } else if position == "mid" {
            panel.update(&mut vcx, |p, cx| {
                super::super::history_paging::handle_history_page_request(
                    p,
                    HistoryPageRequest::LocateQuote {
                        source_message_id: "s-eq-u-000030".into(),
                        return_anchor: None,
                    },
                    cx,
                );
            });
        }
        // Paging must trigger ZERO outbound model requests and create NO memory.sqlite.
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(
            !flowy_core::fs::exists(
                flowy_memory::MemoryService::default_db_path(&root),
            )
            .expect("check memory.sqlite path"),
            "paging must not write memory.sqlite"
        );
        panel.update(&mut vcx, |p, cx| {
            p.fill_prompt("H06_EXACT_PROBE", cx);
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        panel.update(&mut vcx, |p, cx| {
            p.send_prompt(cx);
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while count.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            vcx.run_until_parked();
        }
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "expected exactly 1 outbound request for {position}"
        );
        let raw = bodies.lock().unwrap().remove(0);
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("H06_EXACT_PROBE"));
        captured_bodies.push(normalize_outbound_json(&raw));
        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
    assert_eq!(
        captured_bodies[0], captured_bodies[1],
        "start vs mid diverged"
    );
    assert_eq!(
        captured_bodies[1], captured_bodies[2],
        "mid vs tail diverged"
    );
}

#[gpui::test]
fn r3_r4_r5_r6_r7_l2_regressions(cx: &TestAppContext) {
    let root = crate::test_support::temp_test_path("l2-r3-r7");
    seed_sessions(&root, &[("s-v", 60, true)], Some("s-v"));
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    panel.update(&mut vcx, |p, cx| p.open_session("s-v", cx));
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // R3: whitespace-padded `report_id` and empty `report_id` resolve without looping;
    // missing verification emits notice without stealing focus or recursing.
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |feed, cx| {
            let _ = feed.focus_verification_row("  rep-early-05  ", "", cx);
        });
    });
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, _| {
        assert!(
            p.history_window.first_turn <= 5 && 5 < p.history_window.end_turn
        );
    });
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::JumpToLatest,
            cx,
        );
    });
    vcx.run_until_parked();
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |feed, cx| {
            let _ = feed.focus_verification_row("", "early-fail.md", cx);
        });
    });
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, _| {
        assert!(
            p.history_window.first_turn <= 5 && 5 < p.history_window.end_turn
        );
    });
    let sentinel = vcx.update(|_, cx| cx.focus_handle());
    vcx.update(|w, cx| sentinel.focus(w, cx));
    panel.update(&mut vcx, |p, cx| {
        p.notice = None;
        p.feed.update(cx, |feed, cx| {
            let _ =
                feed.focus_verification_row("  missing-rep  ", "none.md", cx);
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read_entity(&panel, |p, _| p.notice),
        Some("notice.quote_target_missing")
    );
    vcx.update(|w, _cx| assert!(sentinel.is_focused(w)));

    // R4: historical window `0..20` (`has_newer == true`) while busy must not mark folds live.
    panel.update(&mut vcx, |p, cx| {
        let mut w = p.agent.chat_history_window(&ChatHistoryWindowRequest {
            session_id: "s-v".into(),
            view_instance: 9,
            request_seq: 1,
            direction: ChatHistoryDirection::Range {
                first_turn: 0,
                end_turn: 20,
            },
            max_turns: 20,
            max_bytes: usize::MAX,
            known_revision: None,
            known_summary_revision: None,
        });
        assert!(w.has_newer);
        w.history.status = TurnStatus::Running;
        p.feed.update(cx, |feed, cx| feed.sync_window(w, true, cx));
    });
    panel.read_with(&vcx, |p, cx| {
        assert!(
            !p.feed.read(cx).test_any_live_fold(),
            "historical window fold marked live while busy"
        );
    });

    // R5: `0 -> 1` unread on `Unchanged` and no multi-tool double-count within same turn.
    panel.update(&mut vcx, |p, cx| {
        let mut base = p.agent.chat_history_window(&ChatHistoryWindowRequest {
            session_id: "s-v".into(),
            view_instance: 10,
            request_seq: 1,
            direction: ChatHistoryDirection::Range {
                first_turn: 0,
                end_turn: 1,
            },
            max_turns: 1,
            max_bytes: usize::MAX,
            known_revision: None,
            known_summary_revision: None,
        });
        base.session_id = "s-r5".into();
        base.total_turns = 1;
        base.end_turn_index = 1;
        base.has_older = false;
        base.has_newer = false;
        base.global_reply_count = 0;
        base.history = ChatHistory {
            rows: vec![ChatLine::User {
                text: "hello".into(),
                message_id: Some("r5-u0".into()),
                submission: None,
            }],
            ..ChatHistory::default()
        };
        let mut upd = base.clone();
        upd.outcome = ChatHistoryWindowOutcome::Unchanged;
        p.feed.update(cx, |feed, cx| {
            feed.sync_window(base, true, cx);
            feed.set_historical_scroll_anchor(0, 0.0, cx);
            upd.global_reply_count = 1;
            feed.sync_window_unchanged(&upd, cx);
            assert_eq!(feed.test_unread_and_last_turn().0, 1);
            // Mid-turn tool call drops global_reply_count back to 0, then final reply returns to 1.
            upd.global_reply_count = 0;
            feed.sync_window_unchanged(&upd, cx);
            upd.global_reply_count = 1;
            feed.sync_window_unchanged(&upd, cx);
            assert_eq!(
                feed.test_unread_and_last_turn().0,
                1,
                "multi-tool turn double-counted unread"
            );
            // Next turn advances unread to 2.
            upd.total_turns = 2;
            upd.global_reply_count = 2;
            feed.sync_window_unchanged(&upd, cx);
            assert_eq!(feed.test_unread_and_last_turn().0, 2);
        });

        // R5-1: `Loaded` windows with identical historical slice rows must still
        // advance `unread_turns` and reset `last_turn_count` when `total_turns` changes.
        let mut hist_w =
            p.agent.chat_history_window(&ChatHistoryWindowRequest {
                session_id: "s-v".into(),
                view_instance: 12,
                request_seq: 1,
                direction: ChatHistoryDirection::Range {
                    first_turn: 0,
                    end_turn: 20,
                },
                max_turns: 20,
                max_bytes: usize::MAX,
                known_revision: None,
                known_summary_revision: None,
            });
        hist_w.session_id = "s-r5-loaded".into();
        hist_w.total_turns = 25;
        hist_w.has_newer = true;
        hist_w.global_reply_count = 25;
        let same_rows = hist_w.clone();
        p.feed.update(cx, |feed, cx| {
            feed.sync_window(hist_w, true, cx);
            feed.set_historical_scroll_anchor(0, 0.0, cx);
            let mut start_26 = same_rows.clone();
            start_26.total_turns = 26;
            start_26.global_reply_count = 25;
            feed.sync_window(start_26, false, cx);
            assert_eq!(feed.test_unread_and_last_turn(), (0, 25));

            let mut reply_26 = same_rows.clone();
            reply_26.total_turns = 26;
            reply_26.global_reply_count = 26;
            feed.sync_window(reply_26, false, cx);
            assert_eq!(
                feed.test_unread_and_last_turn(),
                (1, 26),
                "Loaded unchanged slice dropped unread count"
            );

            let mut del_26 = same_rows.clone();
            del_26.total_turns = 25;
            del_26.global_reply_count = 25;
            feed.sync_window(del_26, false, cx);
            assert_eq!(
                feed.test_unread_and_last_turn(),
                (1, 25),
                "Loaded unchanged slice kept stale last_turn_count after shrink"
            );

            let mut reply_26b = same_rows;
            reply_26b.total_turns = 26;
            reply_26b.global_reply_count = 26;
            feed.sync_window(reply_26b, false, cx);
            assert_eq!(feed.test_unread_and_last_turn(), (2, 26));
        });
    });

    // R6: `sync_history(None)` captures global `anchor_turn` and `last_turn_count` before zeroing.
    panel.update(&mut vcx, |p, cx| {
        let mut w = p.agent.chat_history_window(&ChatHistoryWindowRequest {
            session_id: "s-v".into(),
            view_instance: 11,
            request_seq: 1,
            direction: ChatHistoryDirection::Range {
                first_turn: 40,
                end_turn: 60,
            },
            max_turns: 20,
            max_bytes: usize::MAX,
            known_revision: None,
            known_summary_revision: None,
        });
        w.session_id = "s-r6-noid".into();
        for row in &mut w.history.rows {
            match row {
                ChatLine::User { message_id, .. }
                | ChatLine::Assistant { message_id, .. } => *message_id = None,
                _ => {}
            }
        }
        p.feed.update(cx, |feed, cx| {
            feed.sync_window(w, true, cx);
            let ix_45 = feed
                .test_lines()
                .iter()
                .position(|l| {
                    matches!(l, ChatLine::User { text, .. } if text.contains("turn 45"))
                })
                .expect("turn 45 present");
            feed.set_historical_scroll_anchor(ix_45, 4.0, cx);
            feed.sync_history(None, ChatHistory::default(), cx);
            let saved = feed
                .test_saved_reading_state("s-r6-noid")
                .expect("saved anchor for outgoing session");
            assert_eq!(saved.anchor_turn, Some(45));
            assert_eq!(saved.last_turn_count, 60);
        });
    });

    // R7: streaming `Assistant(None)` keeps `row_id` on commit; ID-less insert never steals keyed `row_id`.
    panel.update(&mut vcx, |p, cx| {
        p.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("s-r7".into()),
                ChatHistory {
                    rows: vec![ChatLine::Assistant {
                        text: "hi".into(),
                        message_id: None,
                    }],
                    ..ChatHistory::default()
                },
                cx,
            );
            let rid = feed.test_row_ids()[0];
            feed.sync_history(
                Some("s-r7".into()),
                ChatHistory {
                    rows: vec![ChatLine::Assistant {
                        text: "hi!".into(),
                        message_id: Some("a-1".into()),
                    }],
                    ..ChatHistory::default()
                },
                cx,
            );
            assert_eq!(feed.test_row_ids()[0], rid, "commit dropped row_id");
            feed.sync_history(
                Some("s-r7".into()),
                ChatHistory {
                    rows: vec![
                        ChatLine::Assistant {
                            text: "prepended".into(),
                            message_id: None,
                        },
                        ChatLine::Assistant {
                            text: "hi!".into(),
                            message_id: Some("a-1".into()),
                        },
                    ],
                    ..ChatHistory::default()
                },
                cx,
            );
            assert_eq!(
                feed.test_row_ids()[1],
                rid,
                "ID-less row stole keyed row_id"
            );
            assert_ne!(feed.test_row_ids()[0], rid);
        });
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dm22_stale_page_reply_same_message_id_and_session_switch_never_leak(
    cx: &TestAppContext,
) {
    type EmittedSaves =
        Arc<Mutex<Vec<Option<flowy_agent::VerifiedDirectUserMessage>>>>;
    type PageCall = (
        ChatHistoryWindowRequest,
        AsyncGate<Result<ChatHistoryWindow, &'static str>>,
    );

    let root = crate::test_support::temp_test_path("dm22-stale-page");
    let (panel, mut vcx) =
        open_test_panel(cx, root.clone(), LlmConfig::default());

    let emitted: EmittedSaves = Arc::new(Mutex::new(Vec::new()));
    let emitted_sub = Arc::clone(&emitted);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, ev: &StudioEvent, _| {
            if let StudioEvent::SaveMessageAsMemory(verified) = ev {
                emitted_sub.lock().unwrap().push(verified.clone());
            }
        })
        .detach();
    });

    let recorded: Arc<Mutex<Vec<PageCall>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_sub = Arc::clone(&recorded);
    let bg = vcx.background_executor.clone();
    panel.update(&mut vcx, |p, _| {
        p.history_page_observer = Some(Arc::new(move |_, req| {
            let gate = AsyncGate::new();
            rec_sub.lock().unwrap().push((req, gate.clone()));
            bg.spawn(gate)
        }));
    });

    // 1. Submit a genuine direct plain-text message in router session s_a.
    let raw_a = "A 原话不能串到 B";
    let sub_a: u128 = 0x7777_0001;
    let mid_a = format!("submission-{sub_a:032x}");
    let s_a = panel.update(&mut vcx, |p, cx| {
        let sid = p.agent.create_router_session().expect("create s_a");
        p.open_session(&sid, cx);
        let gen0 = p.agent.context_generation();
        p.agent
            .submit_router_direct_submission_if_active(
                sub_a,
                flowy_agent::PromptSubmission {
                    text: raw_a.to_owned(),
                    display_text: None,
                    skills: Vec::new(),
                    references: Vec::new(),
                    attachments: Vec::new(),
                    quote: None,
                },
                Some(flowy_agent::sha256_bytes(raw_a.as_bytes())),
                Some(&sid),
                gen0,
                None,
            )
            .expect("submit direct in s_a");
        sid
    });
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while Instant::now() < deadline {
        let verified = panel.read_with(&vcx, |p, _| {
            !p.agent.session_status(&s_a).is_busy()
                && p.agent.verify_direct_user_message(&s_a, &mid_a).is_some()
        });
        if verified {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        vcx.run_until_parked();
    }
    panel.update(&mut vcx, |p, cx| {
        p.request_save_message_as_memory(Some(&mid_a), cx);
    });
    vcx.run_until_parked();
    let got_a = emitted.lock().unwrap().remove(0).expect("verified in s_a");
    assert_eq!(got_a.session_id, s_a);
    assert_eq!(got_a.message_id, mid_a);
    assert_eq!(got_a.raw_text, raw_a);

    // 2. Park a page reply for s_a carrying mid_a, switch to s_b, then resolve late reply.
    panel.update(&mut vcx, |p, cx| {
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateQuote {
                source_message_id: mid_a.clone(),
                return_anchor: None,
            },
            cx,
        );
    });
    let (req_a, gate_a) = recorded.lock().unwrap().remove(0);
    let stale_a =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_a));
    let s_b = panel.update(&mut vcx, |p, cx| {
        let sid = p.agent.create_router_session().expect("create s_b");
        p.open_session(&sid, cx);
        sid
    });
    gate_a.resolve(Ok(stale_a));
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, cx| {
        let has_leaked = p.feed.read(cx).test_lines().iter().any(|l| {
            matches!(
                l,
                ChatLine::User {
                    message_id: Some(id),
                    ..
                } if id == &mid_a
            )
        });
        assert!(!has_leaked, "stale s_a reply leaked mid_a into s_b feed");
    });
    panel.update(&mut vcx, |p, cx| {
        p.request_save_message_as_memory(Some(&mid_a), cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        emitted.lock().unwrap().remove(0),
        None,
        "request_save_message_as_memory on s_b must fail closed for s_a mid_a"
    );

    // 3. ABA s_a -> s_b -> s_a: stale reply carrying identical mid_a with poisoned text is dropped.
    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_a, cx);
        super::super::history_paging::handle_history_page_request(
            p,
            HistoryPageRequest::LocateQuote {
                source_message_id: mid_a.clone(),
                return_anchor: None,
            },
            cx,
        );
    });
    let (req_aba, gate_aba) = recorded.lock().unwrap().remove(0);
    let mut poisoned =
        panel.read_with(&vcx, |p, _| p.agent.chat_history_window(&req_aba));
    poisoned.history.rows = vec![ChatLine::User {
        text: "POISONED_STALE_TEXT".to_owned(),
        message_id: Some(mid_a),
        submission: None,
    }];
    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_b, cx);
        p.open_session(&s_a, cx);
    });
    gate_aba.resolve(Ok(poisoned));
    vcx.run_until_parked();
    panel.read_with(&vcx, |p, cx| {
        let dump = format!("{:?}", p.feed.read(cx).test_lines());
        assert!(
            !dump.contains("POISONED_STALE_TEXT"),
            "stale ABA reply with identical mid_a polluted s_a feed"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

pub(super) struct MockH1Server {
    addr: SocketAddr,
    base_url: String,
    stop: Arc<AtomicBool>,
    bodies: Arc<Mutex<Vec<String>>>,
    bg_started: Arc<(Mutex<bool>, Condvar)>,
    bg_release: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockH1Server {
    pub(super) fn llm(&self) -> LlmConfig {
        LlmConfig {
            api_key: Some("k".into()),
            base_url: self.base_url.clone(),
            model: "m".into(),
            provider: "openai".into(),
            ..LlmConfig::default()
        }
    }
    pub(super) fn route(&self) -> ServiceRouteDescriptor {
        ServiceRouteDescriptor {
            channel: "byok".into(),
            issuer: "local-test".into(),
            service: "openai".into(),
            endpoint: self.base_url.clone(),
            verified_subject: Some("u".into()),
            billing_identity: "byok".into(),
            credential_ref_version: None,
        }
    }

    pub(super) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let bg_started = Arc::new((Mutex::new(false), Condvar::new()));
        let bg_release = Arc::new((Mutex::new(false), Condvar::new()));
        let (stop_c, bodies_c, started_c, release_c) = (
            Arc::clone(&stop),
            Arc::clone(&bodies),
            Arc::clone(&bg_started),
            Arc::clone(&bg_release),
        );
        let handle = std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_c.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    break;
                };
                let (bodies_t, started_t, release_t) = (
                    Arc::clone(&bodies_c),
                    Arc::clone(&started_c),
                    Arc::clone(&release_c),
                );
                let _ = std::thread::spawn(move || {
                    let _ =
                        stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let mut buf = Vec::new();
                    let mut tmp = [0_u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0_usize;
                    while let Ok(n) = stream.read(&mut tmp) {
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none()
                            && let Some(pos) =
                                buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            header_end = Some(pos + 4);
                            for line in
                                String::from_utf8_lossy(&buf[..pos]).lines()
                            {
                                let lower = line.to_ascii_lowercase();
                                if let Some(v) =
                                    lower.strip_prefix("content-length:")
                                {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                        if let Some(he) = header_end
                            && buf.len() >= he + content_len
                        {
                            break;
                        }
                    }
                    let body = header_end.map_or_else(String::new, |he| {
                        String::from_utf8_lossy(&buf[he..]).into_owned()
                    });
                    if body.is_empty() {
                        return;
                    }
                    let is_qa = body.contains("H1_QA_QUESTION");
                    let is_bg = body.contains("BG_HOLD_TASK");
                    bodies_t.lock().unwrap().push(body);
                    let (ctype, payload) = if is_qa {
                        (
                            "application/json",
                            json!({
                                "choices": [{
                                    "message": {
                                        "content": "ISOLATED_QA_ANSWER"
                                    }
                                }]
                            })
                            .to_string(),
                        )
                    } else {
                        let text = if is_bg {
                            let (lock, cvar) = &*started_t;
                            *lock.lock().unwrap() = true;
                            cvar.notify_all();
                            let (rlock, rcvar) = &*release_t;
                            let mut guard = rlock.lock().unwrap();
                            let deadline =
                                Instant::now() + Duration::from_secs(10);
                            while !*guard && Instant::now() < deadline {
                                guard = rcvar
                                    .wait_timeout(
                                        guard,
                                        Duration::from_millis(50),
                                    )
                                    .unwrap()
                                    .0;
                            }
                            drop(guard);
                            "bg-done".to_owned()
                        } else {
                            "H1 tall line\n".repeat(24)
                        };
                        let chunk = json!({
                            "id": "r",
                            "object": "chat.completion.chunk",
                            "choices": [{
                                "index": 0,
                                "delta": {
                                    "role": "assistant",
                                    "content": text,
                                },
                                "finish_reason": "stop",
                            }]
                        });
                        (
                            "text/event-stream",
                            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                        )
                    };
                    let len = payload.len();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\n\
                         Content-Length: {len}\r\nConnection: close\r\n\r\n\
                         {payload}",
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        Self {
            addr,
            base_url: format!("http://{addr}/v1"),
            stop,
            bodies,
            bg_started,
            bg_release,
            handle: Some(handle),
        }
    }

    fn body_count(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    fn last_body(&self) -> String {
        self.bodies
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn wait_bg_started(&self) {
        let (lock, cvar) = &*self.bg_started;
        let mut guard = lock.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !*guard && Instant::now() < deadline {
            guard = cvar
                .wait_timeout(guard, Duration::from_millis(50))
                .unwrap()
                .0;
        }
        let started = *guard;
        drop(guard);
        assert!(started, "background task did not reach mock server");
    }

    pub(super) fn release_bg(&self) {
        let (lock, cvar) = &*self.bg_release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

impl Drop for MockH1Server {
    fn drop(&mut self) {
        self.release_bg();
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// End-to-end stitch of H1 `#749` old-page pagination and PR-8 roundtrip:
/// load older -> save genuine direct message -> return to same message and
/// scroll offset -> keep attachment draft and active sibling background task ->
/// isolated Q&A -> forget -> restart and send ordinary follow-up.
/// Row-reuse eviction and stale-page ABA barriers are already covered by
/// `dm22_save_as_memory_h1_row_reuse_eviction_and_session_switch` and
/// `dm22_stale_page_reply_same_message_id_and_session_switch_never_leak`.
#[gpui::test]
fn h1_pr8_old_page_save_return_attachment_bg_qa_forget_followup(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("h1-pr8-cross");
    std::fs::create_dir_all(&root).unwrap();
    let att_path = root.join("h1-spec.txt");
    std::fs::write(&att_path, "h1 attachment body").unwrap();
    let server = MockH1Server::start();
    let make_llm = || server.llm();
    let make_route = || server.route();

    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let (panel, mut vcx) = open_test_panel(cx, root.clone(), make_llm());
    let emitted: Arc<
        Mutex<Vec<Option<flowy_agent::VerifiedDirectUserMessage>>>,
    > = Arc::new(Mutex::new(Vec::new()));
    let emitted_sub = Arc::clone(&emitted);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, ev: &StudioEvent, _| {
            if let StudioEvent::SaveMessageAsMemory(v) = ev {
                emitted_sub.lock().unwrap().push(v.clone());
            }
        })
        .detach();
    });

    let (s_h1, s_other, s_bg) = panel.update(&mut vcx, |p, cx| {
        p.initialized = true;
        p.history_window.page_turns = 2;
        p.history_window.retained_max_turns = 4;
        let _ = p.agent.set_service_route(Some(make_route()));
        p.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "m".into(),
            name: "M".into(),
            ..Default::default()
        }]);
        p.set_memory_service(Some(memory.clone()), false, cx);
        let h1 = p.agent.create_router_session().unwrap();
        let other = p.agent.create_router_session().unwrap();
        let bg = p.agent.create_router_session().unwrap();
        for sid in [&h1, &other, &bg] {
            if let SessionRouteStatus::ConfirmationRequired {
                confirmation,
                ..
            } = p.agent.session_route_status(sid)
            {
                let _ = p.agent.confirm_session_route(&confirmation);
            }
        }
        p.open_session(&h1, cx);
        (h1, other, bg)
    });

    let submit_and_wait = |panel: &Entity<StudioPanel>,
                           vcx: &mut gpui::VisualTestContext,
                           sid: &str,
                           sub_id: u128,
                           text: &str| {
        let target_posts = server.body_count() + 1;
        panel.update(vcx, |p, _| {
            let gen0 = p.agent.context_generation();
            p.agent
                .submit_router_direct_submission_if_active(
                    sub_id,
                    PromptSubmission {
                        text: text.to_owned(),
                        display_text: None,
                        skills: Vec::new(),
                        references: Vec::new(),
                        attachments: Vec::new(),
                        quote: None,
                    },
                    Some(sha256_bytes(text.as_bytes())),
                    Some(sid),
                    gen0,
                    None,
                )
                .expect("submit direct");
        });
        let deadline = Instant::now()
            + flowy_core::test_wait_timeout(Duration::from_secs(15));
        while Instant::now() < deadline {
            let idle = panel.update(vcx, |p, cx| {
                let updates = p.agent.drain_updates();
                if !updates.is_empty() {
                    p.process_agent_updates(updates, cx);
                }
                let active =
                    p.agent.active_session_id().as_deref() == Some(sid);
                !p.agent.session_status(sid).is_busy()
                    && (!active
                        || (!p.status.is_busy() && !p.submission_pending))
            });
            vcx.run_until_parked();
            if idle && server.body_count() >= target_posts {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("session {sid} turn `{text}` did not settle");
    };

    // 1. Submit genuine old message (turn 0) + 5 filler turns so turn 0 is
    //    strictly outside the latest 2-turn window.
    let raw_old = "H1_OLD_QUOTE_749 仅作内部复核";
    let sub_old: u128 = 0x7490_0001;
    let mid_old = format!("submission-{sub_old:032x}");
    submit_and_wait(&panel, &mut vcx, &s_h1, sub_old, raw_old);
    for idx in 1_u128..=5 {
        submit_and_wait(
            &panel,
            &mut vcx,
            &s_h1,
            0x7490_0001 + idx,
            &format!("pad-{idx}"),
        );
    }

    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_other, cx);
        p.open_session(&s_h1, cx);
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(
            (p.history_window.first_turn, p.history_window.end_turn),
            (4, 6)
        );
        assert!(p.history_window.has_older);
        let in_latest = p.feed.read(cx).test_lines().iter().any(|l| {
            matches!(
                l,
                ChatLine::User {
                    message_id: Some(id),
                    ..
                } if id == &mid_old
            )
        });
        assert!(!in_latest, "turn 0 must not appear in latest 2-turn window");
    });

    // 2. Load older pages until turn 0 is loaded, then anchor on mid_old.
    for _ in 0..4 {
        let maybe_anchor = panel.read_with(&vcx, |p, _| {
            (p.history_window.first_turn > 0)
                .then(|| p.history_window.oldest_anchor.clone())
                .flatten()
        });
        let Some(anchor) = maybe_anchor else {
            break;
        };
        panel.update(&mut vcx, |p, cx| {
            // Move the reading anchor to the top of the current window before
            // paging older so `clamp_merged_range` evicts the newer tail (same
            // as `h02`).
            p.feed.update(cx, |f, cx| {
                f.set_historical_scroll_anchor(0, 0.0, cx);
            });
            super::super::history_paging::handle_history_page_request(
                p,
                HistoryPageRequest::LoadOlder { anchor },
                cx,
            );
        });
        vcx.run_until_parked();
        vcx.update(|w, cx| w.draw(cx).clear(cx));
    }
    panel.update(&mut vcx, |p, cx| {
        assert_eq!(p.history_window.first_turn, 0);
        assert!(p.history_window.has_newer);
        p.feed.update(cx, |feed, cx| {
            let old_ix = feed
                .test_lines()
                .iter()
                .position(|l| {
                    matches!(
                        l,
                        ChatLine::User {
                            message_id: Some(id),
                            ..
                        } if id == &mid_old
                    )
                })
                .expect("mid_old loaded on older page");
            feed.set_historical_scroll_anchor(old_ix, 12.0, cx);
        });
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));

    // 3. Save genuine direct user message from the older page with excerpt.
    panel.update(&mut vcx, |p, cx| {
        p.request_save_message_as_memory(Some(&mid_old), cx);
    });
    vcx.run_until_parked();
    let verified = emitted
        .lock()
        .unwrap()
        .remove(0)
        .expect("old-page message must verify");
    assert_eq!(verified.session_id, s_h1);
    assert_eq!(verified.message_id, mid_old);
    assert_eq!(verified.raw_text, raw_old);
    let saved_item = block_on_memory(memory.create_item_with_excerpt(
        CreateItemInput {
            subject_id: SELF_SUBJECT_ID.into(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "H1 saved fact".into(),
            body: "H1_SAVED_SECRET_ONLY_991".into(),
        },
        Some(verified.raw_text),
    ))
    .unwrap();

    // 4. Stage attachment + draft, start a sibling background task behind a
    //    bounded barrier, detour via s_other (verifying fail-closed save), and
    //    return to s_h1 -> same message, scroll offset, draft, and bg task.
    panel.update(&mut vcx, |p, cx| {
        p.fill_prompt("H1_DRAFT_WITH_ATT", cx);
        p.attach_staged_file(
            AttachmentReference {
                path: att_path,
                display_name: "h1-spec.txt".into(),
                mime: "text/plain".into(),
                byte_len: 18,
                staged: false,
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    vcx.run_until_parked();

    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_bg, cx);
        let gen0 = p.agent.context_generation();
        p.agent
            .submit_router_direct_submission_if_active(
                0x7490_0099,
                PromptSubmission {
                    text: "BG_HOLD_TASK".into(),
                    display_text: None,
                    skills: Vec::new(),
                    references: Vec::new(),
                    attachments: Vec::new(),
                    quote: None,
                },
                Some(sha256_bytes(b"BG_HOLD_TASK")),
                Some(&s_bg),
                gen0,
                None,
            )
            .expect("submit bg task");
    });
    server.wait_bg_started();

    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_other, cx);
        p.request_save_message_as_memory(Some(&mid_old), cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        emitted.lock().unwrap().remove(0),
        None,
        "saving s_h1 mid_old from s_other must fail closed"
    );

    panel.update(&mut vcx, |p, cx| {
        p.open_session(&s_h1, cx);
        p.revalidate_dialogue_memory(cx);
    });
    vcx.run_until_parked();
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.read_with(&vcx, |p, cx| {
        let feed = p.feed.read(cx);
        assert_eq!(
            feed.first_visible_stable_message_id().as_deref(),
            Some(mid_old.as_str()),
            "returning to s_h1 must restore mid_old anchor"
        );
        let drift = (f32::from(feed.first_visible_offset().offset_in_item)
            - 12.0)
            .abs();
        assert!(drift <= 1.0, "scroll offset drift {drift} > 1px");
        let compiled = p.compiled_draft_submission(cx);
        assert_eq!(compiled.text, "H1_DRAFT_WITH_ATT");
        assert_eq!(compiled.attachments.len(), 1);
        assert_eq!(compiled.attachments[0].display_name, "h1-spec.txt");
        assert!(
            p.agent.session_status(&s_bg).is_busy(),
            "sibling background task must remain active across return"
        );
    });

    server.release_bg();
    wait_until(&mut vcx, "bg session finishes", |v| {
        panel.update(v, |p, cx| {
            let updates = p.agent.drain_updates();
            if !updates.is_empty() {
                p.process_agent_updates(updates, cx);
            }
            !p.agent.session_status(&s_bg).is_busy()
        })
    });
    panel.read_with(&vcx, |p, cx| {
        assert_eq!(p.agent.active_session_id().as_deref(), Some(s_h1.as_str()));
        assert_eq!(
            p.feed.read(cx).first_visible_stable_message_id().as_deref(),
            Some(mid_old.as_str())
        );
    });

    // 5. Select saved item, confirm attachment blocks isolated Q&A (0 POST),
    //    then remove attachment and complete isolated one-shot Q&A.
    panel.update(&mut vcx, |p, cx| {
        p.sync_dialogue_memory_context(false, cx);
        p.open_popover(ActivePopover::MemoryPicker);
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "picker ready", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).test_picker_ready()
        })
    });
    panel.update(&mut vcx, |p, cx| {
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.test_select_candidate(
                &saved_item.id,
                saved_item.row_rev,
                false,
                false,
                0,
                cx,
            );
        });
        p.close_all_popovers();
        p.sync_dialogue_memory_popovers(cx);
    });
    wait_until(&mut vcx, "saved item preview added", |v| {
        panel.read_with(v, |p, cx| {
            p.dialogue_memory.read(cx).pending_selection_count() == 0
                && p.composer
                    .read(cx)
                    .memory_preview_entries()
                    .iter()
                    .any(|e| e.item_id == saved_item.id)
        })
    });

    let posts_before_qa = server.body_count();
    panel.update(&mut vcx, |p, cx| {
        p.request_isolated_memory_qa(cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        panel.read_with(&vcx, |p, _| p.notice),
        Some("memory.qa_plain_text_only")
    );
    assert_eq!(server.body_count(), posts_before_qa);

    wait_until(&mut vcx, "attachment remove button", |v| {
        v.debug_bounds("composer-att-remove-0").is_some()
    });
    let rm_bounds = vcx.debug_bounds("composer-att-remove-0").unwrap();
    vcx.simulate_click(rm_bounds.center(), Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.update(&mut vcx, |p, cx| {
        assert!(p.composer.read(cx).host().attachment_tray().is_empty());
        p.fill_prompt("H1_QA_QUESTION", cx);
    });
    vcx.update(|w, cx| w.draw(cx).clear(cx));
    panel.update(&mut vcx, |p, cx| {
        p.request_isolated_memory_qa(cx);
    });
    wait_until(&mut vcx, "isolated QA confirm modal", |v| {
        panel.read_with(v, |p, cx| {
            p.active_board_modal_scope(cx)
                == Some(crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE)
        })
    });
    panel.update(&mut vcx, |p, cx| {
        assert!(p.board_modal_layer(cx).is_some());
        p.dialogue_memory.update(cx, |dm, cx| {
            dm.confirm_isolated_qa_send(cx);
        });
    });
    wait_until(&mut vcx, "isolated QA answer card", |v| {
        v.debug_bounds("isolated-qa-answer-card").is_some()
    });
    assert_eq!(server.body_count(), posts_before_qa + 1);
    let qa_body = server.last_body();
    assert!(qa_body.contains("H1_QA_QUESTION"));
    assert!(qa_body.contains("H1_SAVED_SECRET_ONLY_991"));

    panel.update(&mut vcx, |p, cx| {
        assert_eq!(p.composer.read(cx).memory_preview_entries(), []);
        let win = p.agent.chat_history_window(&ChatHistoryWindowRequest {
            session_id: s_h1.clone(),
            view_instance: 1,
            request_seq: 1,
            direction: ChatHistoryDirection::Range {
                first_turn: 0,
                end_turn: 20,
            },
            max_turns: 20,
            max_bytes: 256 * 1024,
            known_revision: None,
            known_summary_revision: None,
        });
        let dump = format!("{:?}", win.history.rows);
        assert!(!dump.contains("H1_QA_QUESTION"));
        assert!(!dump.contains("ISOLATED_QA_ANSWER"));
        p.dialogue_memory.update(cx, |dm, cx| {
            let _ = dm.dismiss_isolated_qa_banner(cx);
        });
    });

    // 6. Forget the saved item, restart StudioPanel, and send an ordinary
    //    follow-up verifying provenance cleared and zero memory/QA leakage.
    block_on_memory(memory.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: saved_item.id.clone(),
        expected_rev: saved_item.row_rev,
        include_archived: false,
    }))
    .unwrap();
    let after_forget = block_on_memory(memory.get_manage_item(
        ManageScope::SelfGlobal,
        saved_item.id,
        false,
        memory.current_query_generation(),
    ))
    .unwrap();
    assert!(matches!(
        after_forget,
        ScopedReadOutcome::Fresh { value: None, .. }
    ));

    panel.update(&mut vcx, |p, _| p.agent.prepare_shutdown());
    drop(panel);
    drop(vcx);
    super::close_test_windows(cx);
    drop(memory);
    let memory2 = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("reopen memory service");
    let (panel2, mut vcx2) = open_test_panel(cx, root.clone(), make_llm());
    panel2.update(&mut vcx2, |p, cx| {
        p.initialized = true;
        let _ = p.agent.set_service_route(Some(make_route()));
        if let SessionRouteStatus::ConfirmationRequired {
            confirmation, ..
        } = p.agent.session_route_status(&s_h1)
        {
            let _ = p.agent.confirm_session_route(&confirmation);
        }
        p.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "m".into(),
            name: "M".into(),
            ..Default::default()
        }]);
        p.set_memory_service(Some(memory2.clone()), false, cx);
        p.open_session(&s_h1, cx);
        assert!(
            p.agent
                .verify_direct_user_message(&s_h1, &mid_old)
                .is_none(),
            "in-memory provenance must not survive restart"
        );
        p.fill_prompt("H1_FOLLOWUP_ORDINARY", cx);
    });
    vcx2.update(|w, cx| w.draw(cx).clear(cx));
    let posts_before_followup = server.body_count();
    panel2.update(&mut vcx2, |p, cx| {
        p.send_prompt(cx);
    });
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(20));
    while server.body_count() == posts_before_followup
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
        vcx2.run_until_parked();
    }
    assert_eq!(server.body_count(), posts_before_followup + 1);
    let followup = server.last_body();
    assert!(followup.contains("H1_FOLLOWUP_ORDINARY"));
    assert!(!followup.contains("H1_SAVED_SECRET_ONLY_991"));
    assert!(!followup.contains("H1_QA_QUESTION"));
    assert!(!followup.contains("ISOLATED_QA_ANSWER"));

    drop(panel2);
    drop(memory2);
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}
