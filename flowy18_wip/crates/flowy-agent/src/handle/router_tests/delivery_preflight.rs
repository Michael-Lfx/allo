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
            if !req.tool_names.iter().any(|t| t == "fixture_office_output") {
                return MockReply::Text("销售汇总".into());
            }
            let create = |id: &str, path: &str| {
                call(id, "fixture_office_output", json!({"path":path}))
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
    handle.register_tool_provider(std::sync::Arc::new(
        super::common::office_fixture::OfficeFixture,
    ));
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
        .unwrap()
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
    // Script outputs do not have text-writer WAL rows. The terminal gate
    // must discover any surviving unverified workbook on disk instead.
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

    // Leave the v9 `unified_intake` row active (`running` with its real attempt
    // and slot), as if the process exited between durable receipt settlement
    // and `finish_work_slot`'s `settle_intake`. Boot must reconcile the real
    // `scope=home` row without retrying or reinterpreting the submission.
    if blocked || case == Scenario::MissingSibling {
        let rid = flowy_agent_store::ReceiptId::new(&receipt.id).unwrap();
        let settled_intake = store.get_intake(&rid).unwrap().unwrap();
        assert_eq!(settled_intake.scope_key, "home");
        let attempt_id = receipt.last_attempt_id.as_deref().unwrap();
        let sub = receipt.submission_id.as_deref().unwrap();
        assert_eq!(
            settled_intake
                .attempt_id
                .as_ref()
                .map(flowy_agent_store::AttemptId::as_str),
            Some(attempt_id)
        );
        assert_eq!(
            settled_intake
                .session_id
                .as_ref()
                .map(flowy_agent_store::SessionId::as_str),
            Some(work.work_id.as_str())
        );
        assert_eq!(settled_intake.submission_id.as_deref(), Some(sub));
        drop(store);
        drop(handle);
        let requests_before_restart = server.recorded().len();
        {
            let db = crate::handle::open_existing_test_runtime_db(&root);
            db.create_scalar_function(
                "flowy_store_writer_version",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8
                    | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
                |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
            )
            .unwrap();
            let lease_until_ms =
                i64::try_from(crate::handle::now_ms().saturating_add(60_000))
                    .unwrap_or(i64::MAX);
            let updated = db
                .execute(
                    "UPDATE unified_intake
                     SET status = 'running',
                         assigned_slot = 0,
                         lease_until_ms = ?1
                     WHERE receipt_id = ?2
                       AND kind = 'work'
                       AND scope_key = 'home'
                       AND attempt_id = ?3
                       AND session_id = ?4
                       AND submission_id = ?5",
                    rusqlite::params![
                        lease_until_ms,
                        receipt.id.as_str(),
                        attempt_id,
                        work.work_id.as_str(),
                        sub,
                    ],
                )
                .unwrap();
            assert_eq!(updated, 1);
        }
        let restarted =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        assert!(restarted.run_accepted_once().unwrap().is_none());
        assert_eq!(server.recorded().len(), requests_before_restart);
        let engine = lock(&restarted.inner.engine).clone().unwrap();
        let restored = engine.session(&work.work_id).unwrap();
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
            .unwrap()
            .unwrap();
        assert_eq!(pool.get_work_item(&task).unwrap().unwrap().status, status);
        let recovered_intake = pool.get_intake(&rid).unwrap().unwrap();
        assert_eq!(recovered_intake.assigned_slot, None);
        assert_eq!(recovered_intake.lease_until_ms, None);
        assert_eq!(
            recovered_intake.status,
            if blocked {
                flowy_agent_store::IntakeStatus::NeedsVerification
            } else {
                flowy_agent_store::IntakeStatus::Completed
            }
        );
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
