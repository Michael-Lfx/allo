//! Home end-to-end regression for a verified report and a second, unverified
//! Office file. Only the model is mocked; staging, WAL and publication are real.
use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_until,
};
use crate::handle::{AgentHandle, ChildWorkState, lock};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Cleaned,
    LeftBehind,
    ChangedAfterStage,
    MissingSibling,
}

#[test]
fn cleaned_probe_does_not_poison_verified_report() {
    run(Scenario::Cleaned);
}
#[test]
fn surviving_probe_blocks_before_durable_commit() {
    run(Scenario::LeftBehind);
}
#[test]
fn post_stage_change_blocks_before_durable_commit() {
    run(Scenario::ChangedAfterStage);
}

#[test]
fn verified_subset_remains_partial_with_missing_sibling() {
    run(Scenario::MissingSibling);
}

fn run(case: Scenario) {
    let root = temp_dir("delivery-preflight");
    let probe = Arc::new(Mutex::new(None::<std::path::PathBuf>));
    let test_root = root.to_path_buf();
    let saved = Arc::clone(&probe);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            let call = |id: &str, name: &str, args| {
                MockReply::ToolCalls(vec![(id.into(), name.into(), args)])
            };
            if is_router_req(req) {
                return if req.last_user.contains("当日销售")
                    && req.last_tool_result.is_none()
                {
                    let mut files = vec!["今日销售报表.xlsx"];
                    if case == Scenario::MissingSibling {
                        files.push("附表.xlsx");
                    }
                    call(
                        "dispatch",
                        "dispatch_work",
                        json!({"brief":"生成今日销售报表.xlsx","expected_files":files,"request_id":"sales"}),
                    )
                } else {
                    MockReply::Text("收到".into())
                };
            }
            if !req.tool_names.iter().any(|t| t == "create_xlsx") {
                return MockReply::Text("销售汇总".into());
            }
            let create = |id: &str, path: &str| {
                call(
                    id,
                    "create_xlsx",
                    json!({
                        "path": path, "sheets":[{"name":"明细","columns":[{"header":"金额","format":"number"}],"rows":[[20],[30]]}]
                    }),
                )
            };
            let Some(result) = req.last_tool_result.as_deref() else {
                return create("probe", "probe_time.xlsx");
            };
            let mut data: Value =
                serde_json::from_str(result).unwrap_or_default();
            if data["anchors"].is_array() {
                let path =
                    std::path::PathBuf::from(data["path"].as_str().unwrap());
                if path.ends_with("probe_time.xlsx") {
                    *lock(&saved) = Some(path);
                    return create("report", "今日销售报表.xlsx");
                }
                data["provenance"] =
                    json!([{"field":"明细","kind":"sample_data"}]);
                return call("verify", "verify_artifact", data);
            }
            if data["ok"] == true {
                if case != Scenario::LeftBehind {
                    let path = lock(&saved).clone().unwrap();
                    assert!(path.starts_with(&test_root));
                    std::fs::remove_file(path).unwrap();
                }
                return call(
                    "publish",
                    "publish_file",
                    json!({"path":"今日销售报表.xlsx","delivery_key":"sales-report"}),
                );
            }
            if data["status"] == "staged" && case == Scenario::ChangedAfterStage
            {
                let target = lock(&saved)
                    .clone()
                    .unwrap()
                    .with_file_name("今日销售报表.xlsx");
                assert!(target.starts_with(&test_root));
                std::fs::write(target, b"changed").unwrap();
            }
            MockReply::Text("检查结束".into())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&id, 290_518, "请生成当日销售报表")
        .unwrap();
    wait_until(
        Duration::from_secs(20),
        || {
            !handle.has_busy_session()
                && handle.child_works(&id).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Delivered
                            | ChildWorkState::Failed
                            | ChildWorkState::NeedsVerification
                            | ChildWorkState::Partial
                            | ChildWorkState::Completed
                    )
                })
        },
        "sales worker settles",
    );
    let work = handle.child_works(&id).pop().unwrap();
    let rec = lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .session(&work.work_id)
        .unwrap();
    let receipt = flowy_agent_core::AcceptanceQueue::new(root.to_path_buf())
        .all()
        .unwrap()
        .into_iter()
        .find(|r| r.target_session_id.as_deref() == Some(&work.work_id))
        .expect("worker receipt");
    let blocked =
        matches!(case, Scenario::ChangedAfterStage | Scenario::LeftBehind);
    assert_eq!(receipt.attempts, 1);
    assert_eq!(receipt.dead, blocked);
    assert_eq!(receipt.needs_verification, blocked);
    assert_eq!(receipt.completed_at_ms.is_some(), !blocked);
    let store = handle
        .inner
        .state
        .work_pool
        .existing_runtime_store()
        .unwrap();
    let task = flowy_agent_store::TaskId::new(&receipt.id).unwrap();
    let status = store.get_work_item(&task).unwrap().unwrap().status;
    assert_eq!(
        status,
        if blocked {
            flowy_agent_store::WorkQueueStatus::Failed
        } else {
            flowy_agent_store::WorkQueueStatus::Completed
        }
    );
    let path = lock(&probe).clone().expect("real probe created");
    let wal = store.list_mutation_wal(&task).unwrap();
    assert!(
        wal.iter().any(|row| {
            let target = std::path::Path::new(&row.target_path);
            !crate::local_path::is_lexical_unsafe_path(target)
                && !crate::local_path::is_lexical_unsafe_path(&path)
                && !row.target_path.starts_with(r"\\?\")
                && matches!(
                    (
                        crate::handle::work::normalize_irreversible_bypass_key(
                            &root, target,
                        ),
                        crate::handle::work::normalize_irreversible_bypass_key(
                            &root, &path,
                        ),
                    ),
                    (Ok(a), Ok(b)) if a == b
                )
                && row.intent_state
                    == flowy_agent_store::WalIntentState::Committed
        }),
        "missing Committed WAL row for probe {}: {wal:?}",
        path.display()
    );
    assert_eq!(
        flowy_core::fs::exists(path).unwrap(),
        case == Scenario::LeftBehind
    );
    assert_eq!(
        rec.submission_outcomes.len(),
        1,
        "{:?}",
        rec.submission_outcomes
    );
    if case == Scenario::MissingSibling {
        assert_eq!(work.state, ChildWorkState::Partial, "{work:?}");
        assert_eq!(work.missing_items, vec!["附表.xlsx"]);
        assert_eq!(work.delivered_artifact_ids.len(), 1);
    } else if case == Scenario::Cleaned {
        assert_eq!(
            work.state,
            ChildWorkState::Delivered,
            "{work:?} {:?}",
            rec.submission_outcomes
        );
        assert!(work.verified_passed);
        assert_eq!(work.delivered_artifact_ids.len(), 1);
        assert_eq!(rec.delivery_commits.len(), 1);
    } else {
        assert_eq!(rec.delivery_commits.len(), 0, "{work:?}");
        assert_eq!(work.delivered_artifact_ids.len(), 0);
        assert!(rec.submission_outcomes.values().any(|outcome| matches!(outcome,flowy_agent_core::SubmissionOutcome::Failed {message} if message.contains("DELIVERY_UNVERIFIED"))),"{:?}",rec.submission_outcomes);
    }

    // Leave the pool row non-terminal, as if the process exited between the
    // durable receipt and its SQLite projection. Boot must not retry or
    // reinterpret the existing submission.
    if blocked || case == Scenario::MissingSibling {
        store
            .with_short_write_tx(|tx| {
                assert!(tx.update_work_status(
                    &task,
                    flowy_agent_store::WorkQueueStatus::Queued,
                    1
                )?);
                Ok(())
            })
            .unwrap();
        drop(store);
        drop(handle);
        let restarted =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        let engine = lock(&restarted.inner.engine).clone().unwrap();
        let restored = engine.session(&work.work_id).unwrap();
        let sub = receipt.submission_id.as_deref().unwrap();
        let queue = flowy_agent_core::AcceptanceQueue::new(root.to_path_buf());
        let replay = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(replay.attempts, 1);
        assert_eq!(replay.dead, blocked);
        assert_eq!(replay.needs_verification, blocked);
        let pool = restarted
            .inner
            .state
            .work_pool
            .existing_runtime_store()
            .unwrap();
        assert_eq!(pool.get_work_item(&task).unwrap().unwrap().status, status);
        let artifacts = restarted.inner.state.artifact_store.get().unwrap();
        assert_eq!(
            artifacts.has_delivery_marker(&work.work_id, sub).unwrap(),
            !blocked
        );
        if blocked {
            assert_eq!(
                restored.delivery_commits,
                Vec::<flowy_agent_core::DeliveryCommit>::new()
            );
            assert!(matches!(
                restored.submission_outcomes.get(sub),
                Some(flowy_agent_core::SubmissionOutcome::Failed { .. })
            ));
        } else {
            assert!(crate::handle::submit::committed_partial_worker(
                &restored, sub
            ));
        }
    }
}
