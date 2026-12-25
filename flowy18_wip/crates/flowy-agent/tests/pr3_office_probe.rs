//! Offline loopback acceptance probe for PR3 task-less office chat history
//! search (`search_history`) and hit-scoped readback (`read_history`) across
//! section fold and cold reopen on the same store root.
mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{
    MockReply, PromptGate, RecordedRequest, RouterMockServer, is_router_req,
    temp_dir, wait_idle, wait_until,
};
use flowy_agent::{AgentHandle, FoldSectionOutcome, SessionInvocationRecord};
use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(20);
const OLD_PRICE: &str = "42 万";
const OLD_FILE: &str = "qinghe_quote_v1_old.xlsx";
const CURRENT_BUDGET: &str = "68 万";
const EVIDENCE_FILE: &str = "qinghe_budget_v2_9471.xlsx";
const HOLD_DIRECTIVE: &str = "暂不发送";
const WARM_MARKER: &str = "[PR3_WARM_PROBE]";
const COLD_MARKER: &str = "[PR3_COLD_PROBE]";

type ProbeResult = Result<(), Box<dyn std::error::Error>>;
type SearchRows = Vec<(String, u64, bool, String)>;

fn live_reopen(root: &Path, server: &RouterMockServer) -> AgentHandle {
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    wait_until(LIMIT, || !handle.is_initializing(), "catalog");
    handle.set_autonomous_drain(true);
    handle
}

fn wait_settled(handle: &AgentHandle, router_id: &str, label: &str) {
    wait_idle(handle, router_id, label);
    wait_until(LIMIT, || !handle.has_busy_session(), label);
}

fn latest_hit_id(search_payload: &Value) -> Option<String> {
    search_payload["hits"]
        .as_array()?
        .iter()
        .max_by_key(|h| h["turn_index"].as_u64().unwrap_or(0))
        .and_then(|h| h["hit_id"].as_str())
        .map(str::to_owned)
}

fn handle_query_turn(
    req: &RecordedRequest,
    warm_hit_id: &Mutex<Option<String>>,
    stale_probed: &AtomicBool,
    is_cold: bool,
) -> MockReply {
    let query_args = json!({"query": "清河", "scope": "current", "limit": 5});
    let Some(prev) = req.last_tool_result.as_deref() else {
        if !is_cold {
            return MockReply::ToolCalls(vec![(
                "c-warm-search".into(),
                "search_history".into(),
                query_args,
            )]);
        }
        let stale_id = warm_hit_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        return stale_id.map_or_else(
            || MockReply::Text("缺少热态句柄。".into()),
            |id| {
                MockReply::ToolCalls(vec![(
                    "c-cold-stale-read".into(),
                    "read_history".into(),
                    json!({"hit_id": id, "before": 0, "after": 0}),
                )])
            },
        );
    };
    let Ok(parsed) = serde_json::from_str::<Value>(prev) else {
        if is_cold
            && prev.contains("hit_id is unknown or expired")
            && !stale_probed.swap(true, Ordering::SeqCst)
        {
            return MockReply::ToolCalls(vec![(
                "c-cold-search".into(),
                "search_history".into(),
                query_args,
            )]);
        }
        return MockReply::Text("检索异常中止。".into());
    };
    if parsed.get("hits").is_some() {
        let Some(hit_id) = latest_hit_id(&parsed) else {
            return MockReply::Text("未命中历史。".into());
        };
        if !is_cold {
            *warm_hit_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(hit_id.clone());
        }
        let call_id = if is_cold {
            "c-cold-read"
        } else {
            "c-warm-read"
        };
        return MockReply::ToolCalls(vec![(
            call_id.into(),
            "read_history".into(),
            json!({"hit_id": hit_id, "before": 1, "after": 1}),
        )]);
    }
    if parsed.get("target_message_id").is_some() {
        return MockReply::Text(String::from(if is_cold {
            "冷态核对完成。"
        } else {
            "热态核对完成。"
        }));
    }
    MockReply::Text("意外工具回执。".into())
}

fn parse_invocation_json(
    records: &[SessionInvocationRecord],
    call_id: &str,
) -> Result<(Value, Value), Box<dyn std::error::Error>> {
    let rec = records
        .iter()
        .find(|r| r.tool_call_id == call_id)
        .ok_or("missing tool invocation")?;
    assert!(
        !rec.is_error,
        "unexpected error on {call_id}: {:?}",
        rec.output
    );
    let args = serde_json::from_str(&rec.arguments_json)?;
    let out =
        serde_json::from_str(rec.output.as_deref().ok_or("missing output")?)?;
    Ok((args, out))
}

fn search_signature(payload: &Value) -> Result<SearchRows, &'static str> {
    assert_eq!(payload["reference_only"], true);
    assert_eq!(payload["authorizes_execution"], false);
    assert_eq!(payload["untrusted_historical_data"], true);
    assert_eq!(payload["scope_used"], "current");
    payload["hits"]
        .as_array()
        .ok_or("search hits array")?
        .iter()
        .map(|h| {
            Ok((
                h["source_message_id"].as_str().ok_or("msg_id")?.to_owned(),
                h["turn_index"].as_u64().ok_or("turn_index")?,
                h["in_folded_section"].as_bool().ok_or("folded")?,
                h["fold_boundary_id"].as_str().ok_or("boundary")?.to_owned(),
            ))
        })
        .collect()
}

fn assert_latest_readback(
    read: &Value,
    router_id: &str,
    ids: (&str, &str),
    hit_id: &str,
) -> Result<String, &'static str> {
    let (old_msg_id, latest_msg_id) = ids;
    assert_eq!(read["reference_only"], true);
    assert_eq!(read["authorizes_execution"], false);
    assert_eq!(read["untrusted_historical_data"], true);
    assert_eq!(read["hit_id"], hit_id);
    assert_eq!(read["source_session_id"], router_id);
    assert_eq!(read["source_root_session_id"], router_id);
    assert!(read["source_work_id"].is_null());
    assert_eq!(read["source_kind"], "current_root");
    assert_eq!(read["in_folded_section"], true);
    assert_eq!(read["fold_boundary_id"], latest_msg_id);
    assert_eq!(read["target_message_id"], latest_msg_id);
    assert_ne!(read["target_message_id"], old_msg_id);
    let hit_msg = read["messages"]
        .as_array()
        .ok_or("messages")?
        .iter()
        .find(|m| m["is_hit"] == true)
        .ok_or("hit message row")?;
    assert_eq!(hit_msg["source_message_id"], latest_msg_id);
    assert_eq!(hit_msg["source_role"], "user");
    let text = hit_msg["text"].as_str().ok_or("hit text")?;
    assert!(
        text.contains(CURRENT_BUDGET)
            && text.contains(EVIDENCE_FILE)
            && text.contains(HOLD_DIRECTIVE),
        "{text}"
    );
    assert!(
        !text.contains(OLD_PRICE) && !text.contains(OLD_FILE),
        "{text}"
    );
    Ok(text.to_owned())
}

#[test]
fn office_chat_fold_search_readback_warm_cold_reopen_parity() -> ProbeResult {
    let root = temp_dir("pr3-office-probe");
    let stale_probed = Arc::new(AtomicBool::new(false));
    let hit_ref = Arc::new(Mutex::new(None::<String>));
    let stale_ref = Arc::clone(&stale_probed);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                return MockReply::Text("unexpected-worker-turn".into());
            }
            if req.last_user.contains(OLD_PRICE) {
                MockReply::Text("已收到初版记录。".into())
            } else if req.last_user.contains(EVIDENCE_FILE) {
                MockReply::Text("已记下更正。".into())
            } else if req.last_user.contains(WARM_MARKER) {
                handle_query_turn(req, &hit_ref, &stale_ref, false)
            } else if req.last_user.contains(COLD_MARKER) {
                handle_query_turn(req, &hit_ref, &stale_ref, true)
            } else {
                MockReply::Text("已收到。".into())
            }
        }),
    );

    let (sub_old, sub_latest, sub_warm, sub_cold) =
        (0x9101_u128, 0x9102_u128, 0x9103_u128, 0x9104_u128);
    let old_msg_id = format!("submission-{sub_old:032x}");
    let latest_msg_id = format!("submission-{sub_latest:032x}");
    let handle = live_reopen(&root, &server);
    let router_id = handle.create_router_session()?;
    handle.rename_session(&router_id, "日常办公沟通")?;
    handle.submit_router_message(
        &router_id,
        sub_old,
        &format!("清河项目初版报价 {OLD_PRICE}，先按旧表 {OLD_FILE} 测算。"),
    )?;
    wait_settled(&handle, &router_id, "old quote turn");
    handle.submit_router_message(
        &router_id,
        sub_latest,
        &format!("清河口径更正：当前预算调整为 {CURRENT_BUDGET}，唯一证据文件为 {EVIDENCE_FILE}，当前状态{HOLD_DIRECTIVE}给客户。"),
    )?;
    wait_settled(&handle, &router_id, "correction turn");

    let FoldSectionOutcome::Folded { boundary } =
        handle.request_fold_section(&router_id)?
    else {
        return Err("expected immediate folded boundary".into());
    };
    assert_eq!(
        (boundary.end_turn_id.as_str(), boundary.end_turn_index),
        (latest_msg_id.as_str(), 1)
    );

    let warm_start = server.recorded().len();
    handle.submit_router_message(
        &router_id,
        sub_warm,
        &format!("请核对最新确认口径 {WARM_MARKER}"),
    )?;
    wait_settled(&handle, &router_id, "warm query");
    assert!(
        handle.child_works(&router_id).is_empty()
            && handle.pending_acceptances().is_empty()
    );
    drop(handle);

    let reopened = live_reopen(&root, &server);
    let cold_fold = reopened.fold_state(&router_id);
    assert_eq!(cold_fold.boundaries.len(), 1);
    assert_eq!(cold_fold.boundaries[0].end_turn_id, latest_msg_id);
    let cold_start = server.recorded().len();
    reopened.submit_router_message(
        &router_id,
        sub_cold,
        &format!("重启后复核最新确认口径 {COLD_MARKER}"),
    )?;
    wait_settled(&reopened, &router_id, "cold query");
    assert!(
        reopened.child_works(&router_id).is_empty()
            && reopened.pending_acceptances().is_empty()
    );

    let recorded = server.recorded();
    assert!(recorded.iter().all(is_router_req));
    assert_eq!(
        (cold_start, recorded.len()),
        (warm_start + 3, cold_start + 4)
    );
    for idx in [warm_start, cold_start] {
        assert!(
            recorded[idx]
                .tool_names
                .iter()
                .any(|t| t == "search_history")
        );
        assert!(recorded[idx].tool_names.iter().any(|t| t == "read_history"));
    }

    let invocations = reopened.session_invocation_records(&router_id);
    assert_eq!(invocations.len(), 5);
    assert!(invocations.iter().all(|rec| matches!(
        rec.tool_name.as_str(),
        "search_history" | "read_history"
    )));
    let (_, warm_search) =
        parse_invocation_json(&invocations, "c-warm-search")?;
    let (warm_read_args, warm_read) =
        parse_invocation_json(&invocations, "c-warm-read")?;
    let (_, cold_search) =
        parse_invocation_json(&invocations, "c-cold-search")?;
    let (cold_read_args, cold_read) =
        parse_invocation_json(&invocations, "c-cold-read")?;
    let warm_id = latest_hit_id(&warm_search).ok_or("warm hit_id")?;
    let cold_id = latest_hit_id(&cold_search).ok_or("cold hit_id")?;
    assert_eq!(warm_read_args["hit_id"], warm_id);
    assert_eq!(cold_read_args["hit_id"], cold_id);

    let expected_hits = vec![
        (old_msg_id.clone(), 0, true, latest_msg_id.clone()),
        (latest_msg_id.clone(), 1, true, latest_msg_id.clone()),
    ];
    let warm_sig = search_signature(&warm_search)?;
    assert_eq!(warm_sig, expected_hits);
    assert_eq!(search_signature(&cold_search)?, warm_sig);

    assert!(stale_probed.load(Ordering::SeqCst) && cold_id != warm_id);
    assert!(
        cold_search["hits"]
            .as_array()
            .ok_or("cold hits")?
            .iter()
            .all(|h| h["hit_id"].as_str() != Some(warm_id.as_str()))
    );
    let stale_rec = invocations
        .iter()
        .find(|r| r.tool_call_id == "c-cold-stale-read")
        .ok_or("stale invocation")?;
    assert!(stale_rec.is_error);
    assert_eq!(
        serde_json::from_str::<Value>(&stale_rec.arguments_json)?["hit_id"],
        warm_id
    );
    assert!(
        stale_rec
            .output
            .as_deref()
            .is_some_and(|o| o.contains("hit_id is unknown or expired"))
    );

    let ids = (old_msg_id.as_str(), latest_msg_id.as_str());
    let warm_text =
        assert_latest_readback(&warm_read, &router_id, ids, &warm_id)?;
    let cold_text =
        assert_latest_readback(&cold_read, &router_id, ids, &cold_id)?;
    assert_eq!(warm_text, cold_text);
    assert_eq!(warm_read["messages"], cold_read["messages"]);

    drop(reopened);
    drop(server);
    Ok(())
}
