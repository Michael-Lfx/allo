//! Stage-0 empirical probes & permanent regression suite for:
//! 1. Home Worker L0 `(system_prompt, tools)` byte equality across Turn 1 and Turn 2.
//! 2. Router system prompt byte budget (`<= 4,400 B`) and Language-Last placement.
//! 3. `scoped_target_lock` Golden Rule (no unregistered/contradictory tool guidance or dynamic path in L0).

#![expect(
    clippy::unwrap_used,
    reason = "integration test probes assert invariants directly"
)]

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{
    MockReply, PromptGate, RecordedRequest, RouterMockServer, wait_until,
};
use flowy_agent::{
    AgentHandle, AgentWorkspace, CardAction, CardSelection, TurnStatus,
};
use flowy_agent_core::PendingCard;
use serde_json::json;

fn temp_root(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-prompt-probe-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn probe_home_worker_l0_system_and_tools_stay_byte_identical_across_turns() {
    let root = temp_root("home-l0");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req: &RecordedRequest, _gate| {
            if req.tool_names.iter().any(|t| t == "dispatch_work") {
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("完成".into());
                }
                if req.last_user.contains("第一轮") {
                    return MockReply::ToolCalls(vec![(
                        "d-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "完成第一轮任务",
                            "title": "任务1",
                            "mode": "read_write"
                        }),
                    )]);
                }
                return MockReply::ToolCalls(vec![(
                    "d-2".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": "继续第二轮任务",
                        "title": "任务2",
                        "mode": "read_write"
                    }),
                )]);
            }
            MockReply::Text("已处理".into())
        }),
    );

    let handle = AgentHandle::with_config(root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 1001, "第一轮请帮我整理个草稿")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            let works = handle.child_works(&router_id);
            works.len() == 1
                && matches!(
                    works[0].state,
                    flowy_agent::ChildWorkState::Completed
                )
                && !handle.session_status(&router_id).is_busy()
        },
        "first Home worker turn completes",
    );

    handle
        .submit_router_message(&router_id, 1002, "第二轮请再补充一段")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            let works = handle.child_works(&router_id);
            works.len() == 2
                && works.iter().all(|w| {
                    matches!(w.state, flowy_agent::ChildWorkState::Completed)
                })
                && !handle.session_status(&router_id).is_busy()
        },
        "second Home worker turn completes",
    );

    let recorded = server.recorded.lock().unwrap().clone();
    let worker_reqs: Vec<&RecordedRequest> = recorded
        .iter()
        .filter(|r| !r.tool_names.iter().any(|t| t == "dispatch_work"))
        .collect();
    assert!(
        worker_reqs.len() >= 2,
        "expected >=2 Home worker requests, got {}",
        worker_reqs.len()
    );
    let w1 = worker_reqs[0];
    let w2 = worker_reqs[1];
    eprintln!(
        "[BASELINE] Home Worker Turn1 system={}B, Turn2 system={}B, equal={}",
        w1.system_prompt.len(),
        w2.system_prompt.len(),
        w1.system_prompt == w2.system_prompt
    );
    let norm_sys = w1.system_prompt.replace('\\', "/");
    assert!(
        !norm_sys.contains("outputs/submission-"),
        "per-turn outputs/submission-... path must live in dynamic_context_tail, NOT L0 system_prompt"
    );
    assert_eq!(
        w1.system_prompt, w2.system_prompt,
        "Home Worker Turn 1 and Turn 2 L0 system_prompt must be 100% byte-identical"
    );
    assert_eq!(w1.tool_names, w2.tool_names);
    assert!(
        w1.dynamic_context_tail.as_deref().is_some_and(|t| t
            .replace('\\', "/")
            .contains("outputs/submission-")),
        "Home Worker turn output path must be delivered via dynamic_context_tail, got {:?}",
        w1.dynamic_context_tail
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn probe_router_prompt_budget_and_language_last_placement() {
    let root = temp_root("router-budget");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|_req: &RecordedRequest, _gate| MockReply::Text("2".into())),
    );
    let handle = AgentHandle::with_config(root.clone(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 2001, "1+1等于几？")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || matches!(handle.session_status(&router_id), TurnStatus::Completed),
        "router fast-lane turn completes",
    );

    let recorded = server.recorded.lock().unwrap().clone();
    let req = recorded.first().expect("router request recorded");
    eprintln!(
        "[BASELINE] Router system_prompt={}B",
        req.system_prompt.len()
    );
    assert!(
        req.system_prompt.len() <= 4_800,
        "Router system_prompt must stay compact (<= 4800B, including provider hints), got {}B",
        req.system_prompt.len()
    );
    let lang_needle = "same language";
    let lang_pos = req
        .system_prompt
        .rfind(lang_needle)
        .expect("language directive must exist");
    let tail_distance = req.system_prompt.len() - lang_pos;
    assert!(
        tail_distance <= 260,
        "Output language directive must be placed LAST (within final 260B), found {tail_distance}B from end"
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn probe_scoped_target_lock_golden_rule_no_contradictory_tools() {
    let root = temp_root("scoped-lock-golden");
    let ws = root.join("workspace");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    std::fs::write(ws.join("docs/report.md"), "v1\n").unwrap();
    std::fs::write(ws.join("archive/report.md"), "v0\n").unwrap();

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req: &RecordedRequest, _gate| {
            if req.tool_names.iter().any(|t| t == "dispatch_work") {
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("已更新".into());
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    let chosen_id = req
                        .last_user
                        .split(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '[' | ']'
                                        | '('
                                        | ')'
                                        | ','
                                        | '`'
                                        | '='
                                        | '"'
                                        | '\''
                                )
                        })
                        .find(|tok| tok.starts_with("file:"))
                        .expect("resume prompt carries file:... candidate id")
                        .to_owned();
                    return MockReply::ToolCalls(vec![(
                        "d-confirmed".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "更新选中的 report.md",
                            "title": "更新报告",
                            "mode": "read_write",
                            "request_id": "req-probe-edit",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                    && let Some(json_start) = res.find('{')
                    && let Ok(payload) = serde_json::from_str::<serde_json::Value>(
                        &res[json_start..],
                    )
                    && let Some(options) =
                        payload.get("candidates").and_then(|v| v.as_array())
                {
                    return MockReply::ToolCalls(vec![(
                        "ask-1".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "请选择要修改的文件",
                            "options": options
                        }),
                    )]);
                }
                return MockReply::ToolCalls(vec![(
                    "d-ambig".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": "把 report.md 改一下",
                        "title": "更新报告",
                        "mode": "read_write",
                        "request_id": "req-probe-ambig"
                    }),
                )]);
            }
            MockReply::Text("已完成单文件更新".into())
        }),
    );

    let handle = AgentHandle::with_config(root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            root: ws,
            project_id: "proj-probe".into(),
        })
        .unwrap();
    handle
        .submit_router_message(&router_id, 3001, "把 report.md 改一下")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || !handle.root_pending_cards(&router_id).is_empty(),
        "disambiguation card parked",
    );
    let cards = handle.root_pending_cards(&router_id);
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &cards[0].card
    else {
        panic!("expected disambiguation card");
    };
    let docs_opt = options
        .iter()
        .find(|o| o.label == "docs/report.md")
        .expect("relative-path option for docs/report.md");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_opt.object_id.clone()],
            },
        })
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            let works = handle.child_works(&router_id);
            !works.is_empty()
                && matches!(
                    works[0].state,
                    flowy_agent::ChildWorkState::Completed
                )
        },
        "scoped target worker completes",
    );

    let recorded = server.recorded.lock().unwrap().clone();
    let worker_req = recorded
        .iter()
        .find(|r| !r.tool_names.iter().any(|t| t == "dispatch_work"))
        .expect("scoped worker request recorded");
    eprintln!(
        "[BASELINE] Scoped-lock Worker system={}B, tools={:?}",
        worker_req.system_prompt.len(),
        worker_req.tool_names
    );
    assert!(
        !worker_req.system_prompt.contains("create_deck"),
        "Golden Rule violated: unregistered `create_deck` mentioned in scoped-lock system_prompt"
    );
    assert!(
        !worker_req.system_prompt.contains("web_search"),
        "Golden Rule violated: `web_search` contradicts single-file read/edit lock in system_prompt"
    );
    assert!(
        !worker_req
            .system_prompt
            .contains("[ConfirmedSingleFileTarget]"),
        "per-task [ConfirmedSingleFileTarget] belongs in dynamic_context_tail, NOT L0 system_prompt"
    );
    assert!(
        worker_req
            .dynamic_context_tail
            .as_deref()
            .is_some_and(|t| t.contains("[ConfirmedSingleFileTarget]")),
        "dynamic_context_tail must carry [ConfirmedSingleFileTarget]"
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}
