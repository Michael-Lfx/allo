//! Integration regressions for <=2-round deterministic verification auto-repair
//! budget, unchanged-artifact busy-loop protection, non-repairable isolation,
//! and fail-closed publish gating.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockReply, PromptGate, RouterMockServer, temp_dir, wait_until};
use flowy_agent::{AgentHandle, TurnStatus};
use serde_json::{Value, json};

fn maybe_capture_verify_report(
    last_tool_result: Option<&str>,
    reports: &Arc<Mutex<Vec<Value>>>,
) {
    let Some(raw) = last_tool_result else {
        return;
    };
    if let Ok(parsed) = serde_json::from_str::<Value>(raw)
        && parsed.get("report_id").is_some()
        && parsed.get("next_action").is_some()
    {
        reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(parsed);
    }
}

#[test]
fn repair_succeeds_within_two_rounds_then_publishes() {
    let root = temp_dir("verify-repair-2-rounds");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let publish_reply: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let step_c = Arc::clone(&step);
    let reports_c = Arc::clone(&reports);
    let publish_c = Arc::clone(&publish_reply);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if !req.tool_names.iter().any(|t| t == "fixture_office_output") {
                return MockReply::Text("Q3 Report".into());
            }
            maybe_capture_verify_report(
                req.last_tool_result.as_deref(),
                &reports_c,
            );
            let idx = step_c.fetch_add(1, Ordering::SeqCst);
            if idx == 7 {
                *publish_c.lock().expect("verify repair test") =
                    req.last_tool_result.clone();
            }
            match idx {
                0 => MockReply::ToolCalls(vec![(
                    "c-create-1".into(),
                    "fixture_office_output".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "title": "Q3 Report",
                        "slides": ["draft-v1"]
                    }),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-verify-1".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "Q3 Report"},
                            {"anchor": "S0-body", "value": "final-v3"}
                        ]
                    }),
                )]),
                2 => MockReply::ToolCalls(vec![(
                    "c-create-2".into(),
                    "fixture_office_output".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "title": "Q3 Report",
                        "slides": ["draft-v2-still-mismatch"]
                    }),
                )]),
                3 => MockReply::ToolCalls(vec![(
                    "c-verify-2".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "Q3 Report"},
                            {"anchor": "S0-body", "value": "final-v3"}
                        ]
                    }),
                )]),
                4 => MockReply::ToolCalls(vec![(
                    "c-create-3".into(),
                    "fixture_office_output".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "title": "Q3 Report",
                        "slides": ["final-v3"]
                    }),
                )]),
                5 => MockReply::ToolCalls(vec![(
                    "c-verify-3".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "Q3 Report"},
                            {"anchor": "S0-body", "value": "final-v3"}
                        ]
                    }),
                )]),
                6 => MockReply::ToolCalls(vec![(
                    "c-publish".into(),
                    "publish_file".into(),
                    json!({
                        "path": "q3-report.pptx",
                        "delivery_key": "q3-report",
                        "display_name": "q3-report.pptx"
                    }),
                )]),
                _ => MockReply::Text("Q3 deck repaired and published.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        crate::common::office_fixture::OfficeFixture,
    ));
    let session_id = handle.create_home_session().expect("create home session");
    handle
        .submit_chat(1001, "create Q3 report")
        .expect("submit chat");
    wait_until(
        Duration::from_secs(15),
        || handle.session_status(&session_id) == TurnStatus::Completed,
        "2-round repair turn completed",
    );

    let captured = reports.lock().expect("verify repair test").clone();
    assert_eq!(captured.len(), 3, "expected 3 verify reports: {captured:?}");

    assert_eq!(captured[0]["ok"], false);
    assert_eq!(captured[0]["next_action"], "rerender_once");
    assert_eq!(captured[0]["repair_round"], 1);
    assert_eq!(captured[0]["max_repair_rounds"], 2);
    assert_eq!(captured[0]["remaining_repair_rounds"], 1);
    assert_eq!(captured[0]["repair_budget_exhausted"], false);
    assert!(
        captured[0]["repair_directives"]
            .as_array()
            .is_some_and(|d| !d.is_empty()),
        "round 1 must emit structured repair_directives: {}",
        captured[0]
    );

    assert_eq!(captured[1]["ok"], false);
    assert_ne!(captured[1]["artifact_hash"], captured[0]["artifact_hash"]);
    assert_eq!(captured[1]["next_action"], "rerender_once");
    assert_eq!(captured[1]["repair_round"], 2);
    assert_eq!(captured[1]["max_repair_rounds"], 2);
    assert_eq!(captured[1]["remaining_repair_rounds"], 0);
    assert_eq!(captured[1]["repair_budget_exhausted"], false);
    assert!(
        captured[1]["repair_directives"]
            .as_array()
            .is_some_and(|d| !d.is_empty()),
        "round 2 must emit structured repair_directives: {}",
        captured[1]
    );

    assert_eq!(captured[2]["ok"], true);
    assert_eq!(captured[2]["next_action"], "publish");
    let all_artifacts = handle.artifacts().expect("verify repair test");
    assert_eq!(
        all_artifacts
            .iter()
            .filter(|a| a.manifest.receipt.session_id == session_id)
            .count(),
        1,
        "repaired and verified deck must be published (publish_reply={:?}, artifacts={:?}, lines={:?})",
        publish_reply.lock().expect("verify repair test"),
        all_artifacts,
        handle.session_lines(&session_id)
    );
}

#[test]
fn third_consecutive_failure_locks_clarify_or_rebuild_and_blocks_publish() {
    let root = temp_dir("verify-repair-3rd-lock");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let publish_reply: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let step_c = Arc::clone(&step);
    let reports_c = Arc::clone(&reports);
    let publish_c = Arc::clone(&publish_reply);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Lock Deck".into());
            }
            maybe_capture_verify_report(
                req.last_tool_result.as_deref(),
                &reports_c,
            );
            let idx = step_c.fetch_add(1, Ordering::SeqCst);
            if idx == 7 {
                *publish_c.lock().expect("verify repair test") =
                    req.last_tool_result.clone();
            }
            match idx {
                0 => MockReply::ToolCalls(vec![(
                    "c-create-1".into(),
                    "fixture_office_output".into(),
                    json!({"path": "lock.pptx", "title": "T", "slides": ["bad-1"]}),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-verify-1".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "lock.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-body", "value": "expected-ok"}
                        ]
                    }),
                )]),
                2 => MockReply::ToolCalls(vec![(
                    "c-create-2".into(),
                    "fixture_office_output".into(),
                    json!({"path": "lock.pptx", "title": "T", "slides": ["bad-2"]}),
                )]),
                3 => MockReply::ToolCalls(vec![(
                    "c-verify-2".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "lock.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-body", "value": "expected-ok"}
                        ]
                    }),
                )]),
                4 => MockReply::ToolCalls(vec![(
                    "c-create-3".into(),
                    "fixture_office_output".into(),
                    json!({"path": "lock.pptx", "title": "T", "slides": ["bad-3"]}),
                )]),
                5 => MockReply::ToolCalls(vec![(
                    "c-verify-3".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "lock.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-body", "value": "expected-ok"}
                        ]
                    }),
                )]),
                6 => MockReply::ToolCalls(vec![(
                    "c-publish-blocked".into(),
                    "publish_file".into(),
                    json!({
                        "path": "lock.pptx",
                        "delivery_key": "lock",
                        "display_name": "lock.pptx"
                    }),
                )]),
                _ => MockReply::Text("Stopped after budget exhausted.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        crate::common::office_fixture::OfficeFixture,
    ));
    let session_id = handle.create_home_session().expect("create home session");
    handle
        .submit_chat(1002, "create lock deck")
        .expect("submit chat");
    wait_until(
        Duration::from_secs(15),
        || {
            matches!(
                handle.session_status(&session_id),
                TurnStatus::Completed | TurnStatus::DeliveryFailed
            ) && reports.lock().expect("verify repair test").len() >= 3
        },
        "3rd failure lock turn settled",
    );

    let captured = reports.lock().expect("verify repair test").clone();
    assert_eq!(captured.len(), 3, "expected 3 verify reports: {captured:?}");
    assert_eq!(captured[0]["next_action"], "rerender_once");
    assert_eq!(captured[1]["next_action"], "rerender_once");
    assert_eq!(captured[2]["next_action"], "clarify_or_rebuild");
    assert_eq!(captured[2]["repair_round"], 2);
    assert_eq!(captured[2]["remaining_repair_rounds"], 0);
    assert_eq!(captured[2]["repair_budget_exhausted"], true);
    assert_eq!(captured[2]["repair_stop_reason"], "budget_exhausted");
    assert!(
        publish_reply
            .lock()
            .expect("verify repair test")
            .as_deref()
            .is_some_and(|text| {
                let lower = text.to_ascii_lowercase();
                lower.contains("verification") || lower.contains("blocked")
            }),
        "publish_file must reject exhausted failed artifact: {:?}",
        publish_reply.lock().expect("verify repair test")
    );
    assert!(
        handle
            .artifacts()
            .expect("verify repair test")
            .into_iter()
            .all(|a| a.manifest.receipt.session_id != session_id),
        "failed artifact must never be published"
    );
}

#[test]
fn unchanged_artifact_hash_reverify_stops_busy_loop() {
    let root = temp_dir("verify-repair-same-hash");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let step_c = Arc::clone(&step);
    let reports_c = Arc::clone(&reports);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Busy Loop".into());
            }
            maybe_capture_verify_report(
                req.last_tool_result.as_deref(),
                &reports_c,
            );
            let idx = step_c.fetch_add(1, Ordering::SeqCst);
            match idx {
                0 => MockReply::ToolCalls(vec![(
                    "c-create".into(),
                    "fixture_office_output".into(),
                    json!({"path": "loop.pptx", "title": "T", "slides": ["stale"]}),
                )]),
                1 | 2 => MockReply::ToolCalls(vec![(
                    format!("c-verify-{idx}"),
                    "verify_deck".into(),
                    json!({
                        "path": "loop.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-body", "value": "expected"}
                        ]
                    }),
                )]),
                _ => MockReply::Text("Busy loop stopped.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        crate::common::office_fixture::OfficeFixture,
    ));
    let session_id = handle.create_home_session().expect("create home session");
    handle
        .submit_chat(1003, "check busy loop")
        .expect("submit chat");
    wait_until(
        Duration::from_secs(15),
        || {
            matches!(
                handle.session_status(&session_id),
                TurnStatus::Completed | TurnStatus::DeliveryFailed
            ) && reports.lock().expect("verify repair test").len() >= 2
        },
        "same-hash busy loop turn settled",
    );

    let captured = reports.lock().expect("verify repair test").clone();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0]["next_action"], "rerender_once");
    assert_eq!(captured[1]["artifact_hash"], captured[0]["artifact_hash"]);
    assert_eq!(captured[1]["next_action"], "clarify_or_rebuild");
    assert_eq!(captured[1]["repair_budget_exhausted"], true);
    assert_eq!(captured[1]["repair_stop_reason"], "unchanged_artifact_hash");
}

#[test]
fn anchor_missing_emits_repair_and_reverify_with_directives() {
    let root = temp_dir("verify-repair-anchor-missing");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let step_c = Arc::clone(&step);
    let reports_c = Arc::clone(&reports);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Anchor Missing".into());
            }
            maybe_capture_verify_report(
                req.last_tool_result.as_deref(),
                &reports_c,
            );
            match step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "c-create".into(),
                    "fixture_office_output".into(),
                    json!({"path": "anchors.pptx", "title": "T", "slides": ["body"]}),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-verify-missing".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "anchors.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-missing", "value": "needs-fix"}
                        ]
                    }),
                )]),
                _ => MockReply::Text("Will repair missing anchor.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        crate::common::office_fixture::OfficeFixture,
    ));
    let session_id = handle.create_home_session().expect("create home session");
    handle
        .submit_chat(1004, "verify missing anchor")
        .expect("submit chat");
    wait_until(
        Duration::from_secs(15),
        || {
            matches!(
                handle.session_status(&session_id),
                TurnStatus::Completed | TurnStatus::DeliveryFailed
            ) && !reports.lock().expect("verify repair test").is_empty()
        },
        "missing anchor turn settled",
    );

    let captured = reports.lock().expect("verify repair test").clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["ok"], false);
    assert_eq!(captured[0]["next_action"], "repair_and_reverify");
    assert_eq!(captured[0]["repair_round"], 1);
    assert_eq!(captured[0]["max_repair_rounds"], 2);
    assert_eq!(captured[0]["remaining_repair_rounds"], 1);
    assert_eq!(captured[0]["repair_budget_exhausted"], false);
    let directives = captured[0]["repair_directives"]
        .as_array()
        .expect("repair_directives array");
    assert!(
        directives
            .iter()
            .any(|d| d.as_str().is_some_and(|s| s.contains("S0-missing"))),
        "directives must pinpoint missing anchor S0-missing: {directives:?}"
    );
}

#[test]
fn non_repairable_structure_and_provenance_never_trigger_auto_repair() {
    let root = temp_dir("verify-repair-non-repairable");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let reports: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let step_c = Arc::clone(&step);
    let reports_c = Arc::clone(&reports);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Non Repairable".into());
            }
            maybe_capture_verify_report(
                req.last_tool_result.as_deref(),
                &reports_c,
            );
            match step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "c-create".into(),
                    "fixture_office_output".into(),
                    json!({"path": "short.pptx", "title": "T", "slides": ["only-1-slide"]}),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-verify-short".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "short.pptx",
                        "slides": 1,
                        "anchors": [
                            {"anchor": "S0-title", "value": "T"},
                            {"anchor": "S0-body", "value": "only-1-slide"}
                        ],
                        "provenance": [
                            {"field": "S0-body", "kind": "user_file", "path": "../escape.csv"}
                        ]
                    }),
                )]),
                _ => MockReply::Text("Stopped immediately.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        crate::common::office_fixture::OfficeFixture,
    ));
    let session_id = handle.create_home_session().expect("create home session");
    handle
        .submit_chat(1005, "请生成一份3页汇报 short.pptx 并核验交付")
        .expect("submit chat");
    wait_until(
        Duration::from_secs(15),
        || {
            matches!(
                handle.session_status(&session_id),
                TurnStatus::Completed | TurnStatus::DeliveryFailed
            ) && !reports.lock().expect("verify repair test").is_empty()
        },
        "non-repairable turn settled",
    );

    let captured = reports.lock().expect("verify repair test").clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["ok"], false);
    assert_eq!(captured[0]["next_action"], "clarify_or_rebuild");
    assert_eq!(captured[0]["repair_round"], 0);
    assert_eq!(captured[0]["repair_budget_exhausted"], false);
    assert_eq!(captured[0]["repair_stop_reason"], "non_repairable_issue");
    assert!(
        captured[0]["repair_directives"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "non-repairable failures must not emit auto-repair directives: {}",
        captured[0]
    );
}
