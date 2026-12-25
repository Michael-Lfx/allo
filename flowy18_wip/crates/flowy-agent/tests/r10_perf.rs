//! Fixed local loopback. Run with --nocapture and one test thread.
mod common;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir, wait_idle,
};
use flowy_agent::{AgentHandle, ChatLine, ChildWorkState};
use flowy_agent_core::AcceptanceQueue;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);
type PerfTestResult = Result<(), Box<dyn std::error::Error>>;

enum ReplayFailure {
    Panic(Box<dyn std::any::Any + Send>),
    Error(Box<dyn std::error::Error>),
}

// Synthetic, terminal receipts. Keep the whole journal byte budget fixed.
fn history(count: usize, bytes: usize) -> String {
    let mut data = String::with_capacity(bytes);
    for i in 0..count {
        let id = format!("history-{i}");
        let accepted =
            json!({"event":"accepted","id":id,"text":"","at_ms":1}).to_string();
        let cancelled =
            json!({"event":"cancelled","id":id,"at_ms":2}).to_string();
        let padding = bytes * (i + 1) / count
            - data.len()
            - accepted.len()
            - cancelled.len()
            - 2;
        data.push_str(&accepted.replace(
            r#""text":"""#,
            &format!(r#""text":"{}""#, "x".repeat(padding)),
        ));
        data.push('\n');
        data.push_str(&cancelled);
        data.push('\n');
    }
    assert_eq!(data.len(), bytes);
    data
}

fn seed(root: &Path, count: usize, fixture: &str) -> PerfTestResult {
    use flowy_agent_store::sqlite_runtime::{
        ReceiptChange, ReceiptSnapshot, RuntimeStore,
    };
    // Translate the frozen input pairs into terminal SQL rows outside the timer.
    let store = RuntimeStore::shared_receipt_store(root, true)?
        .ok_or("shared receipt store")?;
    let mut lines = fixture.lines();
    let mut changes = Vec::with_capacity(count);
    while let Some(line) = lines.next() {
        let accepted: Value = serde_json::from_str(line)?;
        let cancelled_line = lines.next().ok_or("missing cancelled line")?;
        let cancelled: Value = serde_json::from_str(cancelled_line)?;
        assert_eq!(accepted["event"], "accepted");
        assert_eq!(cancelled["event"], "cancelled");
        assert_eq!(accepted["id"], cancelled["id"]);
        let id = accepted["id"]
            .as_str()
            .ok_or("accepted fixture id")?
            .to_owned();
        let at = accepted["at_ms"].as_i64().ok_or("accepted fixture at_ms")?;
        let body=json!({"receipt":{"id":id,"created_at_ms":at,"text":accepted["text"],"cancelled":true},"acknowledged":false}).to_string();
        changes.push(ReceiptChange {
            before: None,
            after: ReceiptSnapshot {
                id,
                assignment_id: None,
                dispatch_identity: None,
                dispatch_request_id: None,
                root_session_id: None,
                work: false,
                status: "cancelled".into(),
                attempt_id: None,
                lease_until_ms: None,
                available_at_ms: at,
                created_at_ms: at,
                body,
            },
        });
    }
    assert_eq!(changes.len(), count);
    store.apply_receipt_changes(&changes)?;
    drop(store);
    let queue = AcceptanceQueue::new(root);
    assert_eq!(queue.all()?.len(), count);
    assert_eq!(queue.pending()?.len(), 0);
    Ok(())
}

fn replay(
    count: usize,
    fixture: &str,
    queued: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let root = temp_dir("r10-perf");
    seed(&root, count, fixture)?;
    let gate = PromptGate::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let trace = Arc::clone(&events);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if req.last_user == "hold-main" {
                g.enter_and_wait("held");
                return MockReply::Text("released".into());
            }
            let record = |tag: &'static str| {
                trace
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((tag, Instant::now()));
            };
            if !is_router_req(req) {
                record("worker");
                return MockReply::Text("r10-worker-result".into());
            }
            if req.last_user.starts_with("[WorkEventBatch]") {
                record("announcement");
                return MockReply::Text("r10-visible".into());
            }
            if req.last_tool_result.is_none() {
                record("dispatch");
                return MockReply::ToolCalls(vec![(
                    "r10-call".into(),
                    "dispatch_work".into(),
                    json!({"brief":"r10-worker","request_id":"r10-request","mode":"read_only"}),
                )]);
            }
            record("ack");
            MockReply::Text("r10-dispatched".into())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let sid = handle.create_router_session()?;
    if queued {
        handle.submit_router_message(&sid, 1, "hold-main")?;
        gate.wait_for_key("held", LIMIT);
    }
    let start = Instant::now();
    let submitted = handle.submit_router_message(&sid, 2, "r10-dispatch");
    let submit_us = start.elapsed().as_micros();
    if queued {
        let pending = handle.pending_router_followups(&sid).len();
        gate.release("held");
        assert_eq!(pending, 1);
    }
    assert_eq!(submitted.as_deref(), Ok(sid.as_str()));
    let visible = || {
        handle.session_lines(&sid).iter().filter(|line| matches!(line,ChatLine::Assistant{text,..} if text.contains("r10-worker-result"))).count()
    };
    while visible() == 0 {
        assert!(
            start.elapsed() < LIMIT,
            "no visible result: {:?}, {:?}",
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            handle.child_works(&sid)
        );
        thread::sleep(Duration::from_millis(1));
    }
    let total_us = start.elapsed().as_micros();
    wait_idle(&handle, &sid, "result announcement");
    assert_eq!(visible(), 1);
    while !handle
        .child_works(&sid)
        .iter()
        .any(|work| work.state == ChildWorkState::Completed)
    {
        assert!(
            start.elapsed() < LIMIT,
            "worker settlement timed out: {:?}",
            handle.child_works(&sid)
        );
        thread::sleep(Duration::from_millis(2));
    }
    let works = handle.child_works(&sid);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].state, ChildWorkState::Completed);
    let disk = flowy_agent_core::SessionIndex::load(&root)?;
    let results = &disk
        .get(&sid)
        .ok_or("persisted router session")?
        .question_results;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].worker_id, works[0].work_id);
    assert!(results[0].delivered_to_chat && !results[0].is_error);
    assert!(results[0].body.contains("r10-worker-result"));
    let calls = events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut timestamps = json!({});
    for (key, at) in &calls {
        assert!(timestamps.get(*key).is_none(), "duplicate {key}");
        timestamps[*key] = json!(at.duration_since(start).as_micros());
    }
    for key in ["worker", "dispatch", "ack"] {
        assert!(timestamps.get(key).is_some(), "missing {key}");
    }
    Ok(
        json!({"submit_us":submit_us,"total_us":total_us,"model_calls":calls.len(),"model_request_us":timestamps}),
    )
}

#[test]
fn r10_perf() -> PerfTestResult {
    let formal = std::env::var("R10_PERF").as_deref() == Ok("1");
    let (rounds, samples) = if formal {
        (3, 100)
    } else {
        let smoke = if let Ok(v) = std::env::var("R10_PERF_SMOKE") {
            v.parse::<usize>()?
        } else {
            1
        };
        (1, smoke)
    };
    assert!(samples > 0);

    for round in 1..=rounds {
        for (count, bytes) in [(17, 31_018), (201, 1_741_435)] {
            let fixture = history(count, bytes);
            for queued in [false, true] {
                for sample in usize::from(!formal)..=samples {
                    let result = std::panic::catch_unwind(|| {
                        replay(count, &fixture, queued)
                    });
                    let (mut row, failure) = match result {
                        Ok(Ok(row)) => (row, None),
                        Ok(Err(error)) => (
                            json!({"failed":true}),
                            Some(ReplayFailure::Error(error)),
                        ),
                        Err(error) => (
                            json!({"failed":true}),
                            Some(ReplayFailure::Panic(error)),
                        ),
                    };
                    row["history"] = json!(count);
                    row["bytes"] = json!(bytes);
                    row["queued"] = json!(queued);
                    row["round"] = json!(round);
                    row["sample"] = json!(sample);
                    row["warmup"] = json!(sample == 0);
                    println!("R10_PERF {row}");
                    match failure {
                        Some(ReplayFailure::Panic(error)) => {
                            std::panic::resume_unwind(error);
                        }
                        Some(ReplayFailure::Error(error)) => return Err(error),
                        None => {}
                    }
                }
            }
        }
    }
    Ok(())
}
