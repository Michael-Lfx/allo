use crate::handle::router::DispatchWorkRequest;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, wait_until,
};
use crate::handle::{
    AgentHandle, ChatLine, ChildWorkState, ReceiptState, lock,
};
use flowy_agent_core::{DependencyMode, WorkDependencySpec};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn publication_server() -> RouterMockServer {
    let step = AtomicUsize::new(0);
    RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                return if req.last_user == "prepare inputs"
                    && req.last_tool_result.is_none()
                {
                    MockReply::ToolCalls(vec![(
                        "dispatch-input".into(),
                        "dispatch_work".into(),
                        json!({"brief":"partial inputs","mode":"read_write",
                            "expected_files":["sales.csv","detail.csv"],"request_id":"inputs"}),
                    )])
                } else {
                    MockReply::Text("已记录".into())
                };
            }
            if req.last_tool_result.is_none() {
                step.store(0, Ordering::SeqCst);
            }
            let index = step.fetch_add(1, Ordering::SeqCst);
            let names: &[&str] = match req.last_user.as_str() {
                "partial inputs" => &["sales.csv"],
                "complete inputs" => &["sales.csv", "detail.csv"],
                "compare all inputs" => &["comparison.md"],
                _ => &[],
            };
            let Some(name) = names.get(index / 2) else {
                return MockReply::Text(format!(
                    "Published {}",
                    names.join(", ")
                ));
            };
            let (tool, args) = if index.is_multiple_of(2) {
                let path =
                    Path::new(req.turn_output_dir().unwrap_or(".")).join(name);
                (
                    "write_file",
                    json!({"path": path, "content": format!("item,source\n1,{name}\n")}),
                )
            } else {
                (
                    "publish_file",
                    json!({"path":name,"display_name":name,"delivery_key":name}),
                )
            };
            MockReply::ToolCalls(vec![(
                format!("{}-{index}", req.last_user.replace(' ', "-")),
                tool.into(),
                args,
            )])
        }),
    )
}

#[test]
fn partial_publication_blocks_claim_then_complete_revision_runs_once() {
    let tmp = tempfile::tempdir().unwrap();
    let server = publication_server();
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.set_autonomous_drain(true);
    handle
        .submit_router_message(&router, 9081, "prepare inputs")
        .unwrap();
    let settled = |phase| {
        wait_until(
            Duration::from_secs(20),
            || {
                !handle.has_busy_session()
                    && handle.child_works(&router).iter().any(|w| {
                        w.state == phase
                            && w.delivered_artifact_ids.len()
                                == if phase == ChildWorkState::Partial {
                                    1
                                } else {
                                    2
                                }
                    })
            },
            "source publication and settlement",
        );
    };
    settled(ChildWorkState::Partial);
    let source = &handle.child_works(&router)[0];
    assert_eq!(source.missing_items, ["detail.csv"]);
    let history = handle.chat_history();
    assert!(history.rows.iter().any(|row| matches!(row, ChatLine::Assistant { text, .. } if text.contains("detail.csv"))));
    let dispatch = |request: &str| {
        handle
            .inner
            .dispatch_work_from_router(
                &router,
                DispatchWorkRequest {
                    brief: "compare all inputs".into(),
                    request_id: Some(request.into()),
                    expected_files: vec!["comparison.md".into()],
                    dependency: Some(WorkDependencySpec {
                        depends_on_work_id: source.work_id.clone(),
                        mode: DependencyMode::CurrentValid,
                        pinned_version: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    handle.set_autonomous_drain(false);
    let blocked = dispatch("before-completion");
    let claim = handle.run_accepted_once().unwrap();
    assert!(claim.is_none(), "missing detail.csv must block dispatch");
    let receipt = handle.receipt_by_id(&blocked.receipt_id).unwrap();
    assert!(receipt.dead && receipt.submission_id.is_none());
    assert_eq!(receipt.attempts, 1);
    let engine = lock(&handle.inner.engine).clone().unwrap();
    assert_eq!(
        engine
            .session(&blocked.work_id)
            .unwrap()
            .delivery_commits
            .len(),
        0
    );
    handle.set_autonomous_drain(true);
    handle
        .revise_work(
            &router,
            &source.work_id,
            "complete inputs",
            "supply-detail",
        )
        .unwrap();
    settled(ChildWorkState::Delivered);
    let downstream = dispatch("after-completion");
    wait_until(
        Duration::from_secs(20),
        || {
            !handle.has_busy_session()
                && handle.receipt_state(&downstream.receipt_id)
                    == Some(ReceiptState::Completed)
        },
        "downstream committed",
    );
    let replay = dispatch("after-completion");
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, downstream.receipt_id);
    let requests = server.recorded();
    let mut starts = requests.iter().filter(|req| {
        req.last_user == "compare all inputs" && req.last_tool_result.is_none()
    });
    let prompt = starts
        .next()
        .unwrap()
        .dynamic_context_tail
        .as_deref()
        .unwrap();
    assert!(
        prompt.contains("bound_version: v2")
            && prompt.contains("sales.csv")
            && prompt.contains("detail.csv"),
        "{prompt}"
    );
    assert!(starts.next().is_none());
    let worker = engine.session(&downstream.work_id).unwrap();
    assert_eq!(worker.delivery_commits.len(), 1);
    let commit = &worker.delivery_commits[0];
    assert_eq!(commit.dependency.as_ref().unwrap().version, 2);
    assert_eq!(commit.artifact_ids.len(), 1);
    assert!(
        handle
            .artifact_store()
            .unwrap()
            .has_delivery_marker(&worker.id, &commit.submission_id)
            .unwrap()
    );
}
