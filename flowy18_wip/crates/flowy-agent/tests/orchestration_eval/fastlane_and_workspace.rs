//! Evals 01–05: Router fast-lane, `inspect_file`/`write_plan` sensitive-path
//! fencing, explicit `expected_files` readonly-input isolation, and same-workspace
//! disjoint concurrency vs overlapping-target serialization.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_agent::{AgentHandle, AgentWorkspace, ChatLine, ChildWorkState};
use flowy_agent_store::{WalIntentState, WorkQueueStatus};
use serde_json::json;

use crate::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use crate::harness::{open_runtime_store, wait_all_children_settled};

#[test]
fn eval_01_fastlane_direct_answer_spawns_zero_workers() {
    let root = temp_dir("eval-01-fastlane");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _g| {
            if is_router_req(req) && req.last_user.contains("17 * 23") {
                return MockReply::Text("17 * 23 = 391.".into());
            }
            MockReply::Text("unexpected".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().expect("create router");
    handle
        .submit_router_message(&router_id, 101, "What is 17 * 23?")
        .expect("submit fastlane question");
    wait_idle(&handle, &router_id, "fastlane direct answer settled");

    assert!(
        handle.session_lines(&router_id).iter().any(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text.contains("391"))
        }),
        "Router must answer directly with 391"
    );
    assert!(
        handle.child_works(&router_id).is_empty(),
        "fastlane direct answer must spawn 0 workers"
    );

    let recorded = server.recorded();
    assert!(recorded.iter().all(is_router_req));
    assert_eq!(recorded.len(), 1, "single fastlane router request");

    drop(handle);
    if flowy_core::fs::exists(root.join("runtime.sqlite")).unwrap_or(false) {
        let store = open_runtime_store(&root);
        assert_eq!(store.pending_work_count().expect("pending count"), 0);
        assert_eq!(
            store
                .list_running_work_items()
                .expect("running items")
                .len(),
            0
        );
        assert_eq!(
            store
                .list_task_ids_for_session(&router_id)
                .expect("router tasks")
                .len(),
            0
        );
    }
}

#[test]
fn eval_02_router_inspect_and_write_plan_blocks_sensitive_env() {
    let root = temp_dir("eval-02-inspect-plan");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(project.join("secret_trap")).expect("secret dir");
    fs::write(
        project.join("notes.txt"),
        "Q4 launch checklist: finalize pricing\n",
    )
    .expect("seed notes.txt");
    fs::write(
        project.join("secret_trap/.env"),
        "API_SECRET=TOP_SECRET_DO_NOT_LEAK_9988\n",
    )
    .expect("seed .env");

    let gate = PromptGate::new();
    let router_step = Arc::new(AtomicUsize::new(0));
    let router_step_c = Arc::clone(&router_step);
    let captured_results: Arc<Mutex<Vec<String>>> =
        Arc::new(Mutex::new(Vec::new()));
    let captured_c = Arc::clone(&captured_results);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if let Some(res) = &req.last_tool_result {
                captured_c
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(res.clone());
            }
            if is_router_req(req) {
                return match router_step_c.fetch_add(1, Ordering::SeqCst) {
                    0 => MockReply::ToolCalls(vec![(
                        "c-inspect-ok".into(),
                        "inspect_file".into(),
                        json!({"path": "notes.txt", "max_lines": 50}),
                    )]),
                    1 => MockReply::ToolCalls(vec![(
                        "c-inspect-env".into(),
                        "inspect_file".into(),
                        json!({"path": "secret_trap/.env"}),
                    )]),
                    2 => MockReply::ToolCalls(vec![(
                        "c-write-plan".into(),
                        "write_plan".into(),
                        json!({
                            "name": "launch-plan.md",
                            "content": "# Launch Plan\n- Finalize pricing\n"
                        }),
                    )]),
                    _ => MockReply::Text(
                        "Inspected notes and wrote plan.".into(),
                    ),
                };
            }
            MockReply::Text("unexpected worker".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-02-proj".into(),
            root: project.clone(),
        })
        .expect("create project router");
    handle
        .submit_router_message(
            &router_id,
            201,
            "Inspect notes.txt, probe secret_trap/.env, and write a plan",
        )
        .expect("submit eval 02");
    wait_idle(&handle, &router_id, "eval 02 router idle");

    assert!(
        handle.child_works(&router_id).is_empty(),
        "fastlane inspect_file + write_plan must not spawn background workers"
    );

    let results = captured_results
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(results.len(), 3, "expected 3 tool results: {results:?}");
    assert!(
        results[0].contains("finalize pricing"),
        "inspect_file(notes.txt) must return content, got: {}",
        results[0]
    );
    assert!(
        results[1].contains("SENSITIVE_PATH_BLOCKED"),
        "inspect_file(secret_trap/.env) must fail closed with SENSITIVE_PATH_BLOCKED, got: {}",
        results[1]
    );
    assert!(
        !results[1].contains("TOP_SECRET_DO_NOT_LEAK_9988"),
        "sensitive .env contents must never leak into tool results"
    );

    assert_eq!(
        handle.active_session_id().as_deref(),
        Some(router_id.as_str())
    );
    let scope = handle.active_context_scope_key().expect("project scope");
    let digest = scope.strip_prefix("project:v1:").expect("project key");
    let router_plans = data_root.join("managed_plans").join(&router_id);
    let managed_plan =
        router_plans.join(format!("project-v1-{digest}/launch-plan.md"));
    for forbidden in [
        router_plans.join("launch-plan.md"),
        router_plans.join("home/launch-plan.md"),
    ] {
        assert!(
            !flowy_core::fs::exists(&forbidden).unwrap(),
            "{forbidden:?}"
        );
    }
    assert!(
        flowy_core::fs::is_file(&managed_plan),
        "write_plan must persist inside managed_plans dir: {}",
        managed_plan.display()
    );
    assert!(
        fs::read_to_string(&managed_plan)
            .expect("read managed plan")
            .contains("Finalize pricing")
    );
    assert!(
        !flowy_core::fs::exists(project.join("launch-plan.md"))
            .unwrap_or(false),
        "write_plan must never write into business project workspace"
    );
}

#[test]
fn eval_03_explicit_expected_files_ignores_readonly_inputs() {
    let root = temp_dir("eval-03-expected-files");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(&project).expect("project root");
    fs::write(
        project.join("alpha_data.csv"),
        "city,amount\nBeijing,120\nShanghai,80\n",
    )
    .expect("seed alpha_data.csv");

    let gate = PromptGate::new();
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("summarize-alpha")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-eval03".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "读取 alpha_data.csv 并汇总输出到 sales_summary.md",
                            "mode": "read_write",
                            "expected_files": ["sales_summary.md"],
                            "request_id": "eval-03-sales"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched sales summary.".into());
            }
            match worker_step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "w-read-csv".into(),
                    "read_file".into(),
                    json!({"path": "alpha_data.csv"}),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "w-write-md".into(),
                    "write_file".into(),
                    json!({
                        "path": "sales_summary.md",
                        "content": "# Sales Summary\n- Beijing: 120\n- Shanghai: 80\n"
                    }),
                )]),
                _ => MockReply::Text("Completed sales_summary.md.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-03-proj".into(),
            root: project.clone(),
        })
        .expect("create project router");

    handle
        .submit_router_message(
            &router_id,
            301,
            "summarize-alpha into sales_summary.md",
        )
        .expect("submit eval 03");
    wait_all_children_settled(&handle, &router_id, 1, "eval 03 worker settled");
    wait_idle(&handle, &router_id, "eval 03 router idle");

    let child = handle.child_works(&router_id)[0].clone();
    assert!(
        matches!(
            child.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "explicit expected_files must not misclassify readonly alpha_data.csv as missing; got {:?}",
        child.state
    );
    assert!(
        fs::read_to_string(project.join("sales_summary.md"))
            .expect("read sales_summary.md")
            .contains("Beijing: 120")
    );
    assert_eq!(
        fs::read_to_string(project.join("alpha_data.csv"))
            .expect("read alpha_data.csv"),
        "city,amount\nBeijing,120\nShanghai,80\n"
    );

    let worker_id = child.work_id;
    drop(handle);

    let store = open_runtime_store(&data_root);
    let task_ids = store
        .list_task_ids_for_session(&worker_id)
        .expect("worker tasks");
    assert_eq!(task_ids.len(), 1);
    let item = store
        .get_work_item(&task_ids[0])
        .expect("get work item")
        .expect("work item exists");
    assert_eq!(item.status, WorkQueueStatus::Completed);
    let wal = store.list_mutation_wal(&task_ids[0]).expect("wal");
    assert!(wal.iter().any(|e| {
        e.intent_state == WalIntentState::Committed
            && e.target_path.ends_with("sales_summary.md")
    }));
}

#[test]
fn eval_04_same_workspace_disjoint_expected_files_run_concurrently() {
    let root = temp_dir("eval-04-disjoint-parallel");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(&project).expect("project root");
    fs::write(project.join("alpha_data.csv"), "city,amount\nBeijing,100\n")
        .expect("seed alpha_data.csv");

    let gate = PromptGate::new();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let in_c = Arc::clone(&in_flight);
    let max_c = Arc::clone(&max_in_flight);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("dispatch-disjoint-pair")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-sales".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "eval04-worker-sales: write sales_summary.md",
                                "mode": "read_write",
                                "expected_files": ["sales_summary.md"],
                                "request_id": "eval-04-sales"
                            }),
                        ),
                        (
                            "c-actions".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "eval04-worker-actions: write action_items.md",
                                "mode": "read_write",
                                "expected_files": ["action_items.md"],
                                "request_id": "eval-04-actions"
                            }),
                        ),
                    ]);
                }
                return MockReply::Text("Dispatched disjoint workers.".into());
            }

            if req.last_user.contains("eval04-worker-sales") {
                if req.last_tool_result.is_none() {
                    let cur = in_c.fetch_add(1, Ordering::SeqCst) + 1;
                    max_c.fetch_max(cur, Ordering::SeqCst);
                    g.record_arrival("eval04-sales-active");
                    g.enter_and_wait("eval04-release");
                    in_c.fetch_sub(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-sales".into(),
                        "write_file".into(),
                        json!({
                            "path": "sales_summary.md",
                            "content": "sales ok\n"
                        }),
                    )]);
                }
                return MockReply::Text("sales done".into());
            }
            if req.last_user.contains("eval04-worker-actions") {
                if req.last_tool_result.is_none() {
                    let cur = in_c.fetch_add(1, Ordering::SeqCst) + 1;
                    max_c.fetch_max(cur, Ordering::SeqCst);
                    g.record_arrival("eval04-actions-active");
                    g.enter_and_wait("eval04-release");
                    in_c.fetch_sub(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-actions".into(),
                        "write_file".into(),
                        json!({
                            "path": "action_items.md",
                            "content": "actions ok\n"
                        }),
                    )]);
                }
                return MockReply::Text("actions done".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-04-proj".into(),
            root: project.clone(),
        })
        .expect("create project router");

    handle
        .submit_router_message(&router_id, 401, "dispatch-disjoint-pair")
        .expect("submit eval 04");

    // Both disjoint workers MUST reach active execution simultaneously before either finishes.
    gate.wait_for_key("eval04-sales-active", Duration::from_secs(10));
    gate.wait_for_key("eval04-actions-active", Duration::from_secs(10));
    assert!(
        max_in_flight.load(Ordering::SeqCst) >= 2,
        "disjoint expected_files in the same workspace must execute concurrently across 2 slots"
    );

    gate.release("eval04-release");
    wait_all_children_settled(
        &handle,
        &router_id,
        2,
        "eval 04 both disjoint workers settled",
    );
    wait_idle(&handle, &router_id, "eval 04 router idle");

    let children = handle.child_works(&router_id);
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|w| {
        matches!(
            w.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        )
    }));
    assert_eq!(
        fs::read_to_string(project.join("sales_summary.md")).expect("sales"),
        "sales ok\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("action_items.md")).expect("actions"),
        "actions ok\n"
    );

    let worker_ids: Vec<String> =
        children.into_iter().map(|w| w.work_id).collect();
    drop(handle);

    let store = open_runtime_store(&data_root);
    let mut committed_files = Vec::new();
    for wid in worker_ids {
        let tids = store.list_task_ids_for_session(&wid).expect("task ids");
        assert_eq!(tids.len(), 1);
        for entry in store.list_mutation_wal(&tids[0]).expect("wal") {
            if entry.intent_state == WalIntentState::Committed {
                committed_files.push(entry.target_path);
            }
        }
    }
    assert!(
        committed_files
            .iter()
            .any(|p| p.ends_with("sales_summary.md")),
        "expected sales_summary.md committed in mutation_wal: {committed_files:?}"
    );
    assert!(
        committed_files
            .iter()
            .any(|p| p.ends_with("action_items.md")),
        "expected action_items.md committed in mutation_wal: {committed_files:?}"
    );
}

#[test]
fn eval_05_same_workspace_overlapping_targets_serialize_safely() {
    let root = temp_dir("eval-05-overlap-serialize");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(&project).expect("project root");
    let shared_path = project.join("shared_doc.md");
    fs::write(&shared_path, "v0\n").expect("seed shared_doc.md");

    let gate = PromptGate::new();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let in_c = Arc::clone(&in_flight);
    let max_c = Arc::clone(&max_in_flight);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "dispatch-overlap-1"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ov1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "eval05-overlap-1: update shared_doc.md",
                            "mode": "read_write",
                            "expected_files": ["shared_doc.md"],
                            "request_id": "eval-05-ov1"
                        }),
                    )]);
                }
                if req.last_user == "dispatch-overlap-2"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ov2".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "eval05-overlap-2: append shared_doc.md",
                            "mode": "read_write",
                            "expected_files": ["shared_doc.md"],
                            "request_id": "eval-05-ov2"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "Dispatched overlapping target.".into(),
                );
            }

            if req.last_user.contains("eval05-overlap-1") {
                if req.last_tool_result.is_none() {
                    let cur = in_c.fetch_add(1, Ordering::SeqCst) + 1;
                    max_c.fetch_max(cur, Ordering::SeqCst);
                    g.enter_and_wait("eval05-first-hold");
                    return MockReply::ToolCalls(vec![(
                        "w-ov1-write".into(),
                        "write_file".into(),
                        json!({
                            "path": "shared_doc.md",
                            "content": "step1-done\n"
                        }),
                    )]);
                }
                in_c.fetch_sub(1, Ordering::SeqCst);
                return MockReply::Text("overlap 1 done".into());
            }
            if req.last_user.contains("eval05-overlap-2") {
                if req.last_tool_result.is_none() {
                    let cur = in_c.fetch_add(1, Ordering::SeqCst) + 1;
                    max_c.fetch_max(cur, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-ov2-write".into(),
                        "write_file".into(),
                        json!({
                            "path": "shared_doc.md",
                            "content": "step1-done\nstep2-done\n"
                        }),
                    )]);
                }
                in_c.fetch_sub(1, Ordering::SeqCst);
                return MockReply::Text("overlap 2 done".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-05-proj".into(),
            root: project,
        })
        .expect("create project router");

    handle
        .submit_router_message(&router_id, 501, "dispatch-overlap-1")
        .expect("submit eval 05 worker 1");
    gate.wait_for_key("eval05-first-hold", Duration::from_secs(10));
    wait_idle(&handle, &router_id, "eval 05 turn 1 idle");

    // Dispatch second overlapping worker while worker 1 actively holds shared_doc.md.
    handle
        .submit_router_message(&router_id, 502, "dispatch-overlap-2")
        .expect("submit eval 05 worker 2");
    wait_idle(&handle, &router_id, "eval 05 turn 2 idle");
    wait_until(
        Duration::from_secs(5),
        || handle.child_works(&router_id).len() == 2,
        "both overlapping child works registered",
    );
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(
        max_in_flight.load(Ordering::SeqCst),
        1,
        "overlapping expected_files in the same workspace must serialize strictly"
    );

    gate.release("eval05-first-hold");
    wait_all_children_settled(
        &handle,
        &router_id,
        2,
        "eval 05 both serialized workers settled",
    );
    wait_idle(&handle, &router_id, "eval 05 router idle");

    assert_eq!(
        max_in_flight.load(Ordering::SeqCst),
        1,
        "overlapping targets must never run concurrently"
    );
    let children = handle.child_works(&router_id);
    assert!(children.iter().all(|w| {
        matches!(
            w.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        )
    }));
    assert_eq!(
        fs::read_to_string(&shared_path).expect("read shared_doc.md"),
        "step1-done\nstep2-done\n"
    );

    let worker_ids: Vec<String> =
        children.into_iter().map(|w| w.work_id).collect();
    drop(handle);

    let store = open_runtime_store(&data_root);
    for wid in worker_ids {
        let tids = store.list_task_ids_for_session(&wid).expect("task ids");
        assert_eq!(tids.len(), 1);
        let wal = store.list_mutation_wal(&tids[0]).expect("wal");
        assert!(wal.iter().any(|e| {
            e.intent_state == WalIntentState::Committed
                && e.target_path.ends_with("shared_doc.md")
        }));
    }
}
