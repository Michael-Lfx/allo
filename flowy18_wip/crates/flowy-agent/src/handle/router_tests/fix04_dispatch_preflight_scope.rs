//! FIX-04 permanent regression tests:
//! - Home primary Router + Project A `xlsx_preflight` via real `dispatch_work` path
//! - Same-name file disambiguation scoped strictly to authorized Project workspace
//! - Card selection + Project A -> Project B switch + approval resume & single-file lock
//! - Fail-closed on file replace, file delete, workspace revoke/junction, card deny,
//!   cross-project candidate smuggling, and post-selection target substitution
//! - Existing Worker revision (`target_work_id` / `revise_work`) preserving original
//!   Worker identity, workspace, and valid permission across project switches.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_agent_core::{PendingCard, SessionOrigin};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::*;
use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_until,
};

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn snapshot_dir_hashes(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if meta.is_dir() {
                out.insert(format!("{rel}/"), "dir".to_owned());
                walk(base, &path, out);
            } else if meta.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                out.insert(rel, sha256_hex(&bytes));
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

fn build_protected_formula_xlsx() -> Vec<u8> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("历史").unwrap();
    sheet.write_number(0, 0, 20).unwrap();
    sheet
        .write_formula(
            0,
            1,
            rust_xlsxwriter::Formula::new("=MEDIAN(A1:A2)").set_result("20"),
        )
        .unwrap();
    book.save_to_buffer().unwrap()
}

fn extract_file_candidate_id(text: &str) -> String {
    text.split(|ch: char| {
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
                    | ';'
                    | '；'
            )
    })
    .find(|tok| tok.starts_with("file:"))
    .expect("resume prompt carries host-issued file:... candidate id")
    .to_owned()
}

fn parse_ambiguous_candidates(tool_result: &str) -> Vec<Value> {
    let json_start = tool_result
        .find('{')
        .expect("AMBIGUOUS_TARGET_REQUIRES_CHOICE includes JSON payload");
    let payload: Value =
        serde_json::from_str(&tool_result[json_start..]).unwrap();
    payload["candidates"]
        .as_array()
        .expect("candidates array")
        .clone()
}

fn canonical_clean(path: &Path) -> PathBuf {
    crate::resolve_safe_local_dir(path)
        .unwrap_or_else(|| crate::strip_verbatim_prefix(path))
}

#[test]
fn fix04_home_primary_router_project_a_xlsx_preflight_and_guardrails() {
    let root = temp_dir("fix04-xlsx-preflight");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("dir1")).unwrap();
    std::fs::create_dir_all(proj_a.join("dir2")).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    let xlsx_bytes = build_protected_formula_xlsx();
    let xlsx_sha = sha256_hex(&xlsx_bytes);
    let source_xlsx = proj_a.join("sales_source.xlsx");
    let other_b_xlsx = proj_b.join("sales_source.xlsx");
    std::fs::write(&source_xlsx, &xlsx_bytes).unwrap();
    // Same basename and identical bytes inside Project A and across Project B.
    std::fs::write(proj_a.join("dir1/sales_source.xlsx"), &xlsx_bytes).unwrap();
    std::fs::write(proj_a.join("dir2/sales_source.xlsx"), &xlsx_bytes).unwrap();
    std::fs::write(&other_b_xlsx, &xlsx_bytes).unwrap();
    std::fs::write(proj_a.join("notes.txt"), "keep-untouched\n").unwrap();
    std::fs::write(proj_b.join("b_notes.txt"), "keep-b\n").unwrap();
    let before_a = snapshot_dir_hashes(&proj_a);
    let before_b = snapshot_dir_hashes(&proj_b);

    let router_results =
        Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let router_results_c = Arc::clone(&router_results);
    let inspect_ok_result = Arc::new(Mutex::new(String::new()));
    let inspect_ok_result_c = Arc::clone(&inspect_ok_result);
    let inspect_rel_escape_result = Arc::new(Mutex::new(String::new()));
    let inspect_rel_escape_result_c = Arc::clone(&inspect_rel_escape_result);
    let inspect_abs_escape_result = Arc::new(Mutex::new(String::new()));
    let inspect_abs_escape_result_c = Arc::clone(&inspect_abs_escape_result);
    let preflight_result = Arc::new(Mutex::new(String::new()));
    let preflight_result_c = Arc::clone(&preflight_result);
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_c = Arc::clone(&worker_calls);
    let worker_tool_violation = Arc::new(Mutex::new(String::new()));
    let worker_tool_violation_c = Arc::clone(&worker_tool_violation);
    let existing_work_id = Arc::new(Mutex::new(String::new()));
    let existing_work_id_c = Arc::clone(&existing_work_id);
    let other_b_for_worker = other_b_xlsx;

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("预检汇报完毕。".into());
                }
                if let Some(res) = req.last_tool_result.as_deref() {
                    router_results_c
                        .lock()
                        .unwrap()
                        .insert(req.last_user.clone(), res.to_owned());
                    return MockReply::Text("已收到派发结果。".into());
                }
                if req.last_user == "PREFLIGHT_PROJ_A_OK" {
                    return MockReply::ToolCalls(vec![(
                        "call-pf-ok".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "只读工具预检任务。检查 sales_source.xlsx 历史 A1=100，禁止落盘。",
                            "request_id": "fix04-pf-ok"
                        }),
                    )]);
                }
                if req.last_user == "PREFLIGHT_PURE_HOME" {
                    return MockReply::ToolCalls(vec![(
                        "call-pf-home".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "纯 Home 下预检 sales_source.xlsx。",
                            "request_id": "fix04-pf-home"
                        }),
                    )]);
                }
                if req.last_user == "PREFLIGHT_WITH_EXPECTED_FILES" {
                    return MockReply::ToolCalls(vec![(
                        "call-pf-exp".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "预检并输出 preview.xlsx。",
                            "expected_files": ["preview.xlsx"],
                            "request_id": "fix04-pf-exp"
                        }),
                    )]);
                }
                if req.last_user == "PREFLIGHT_WITH_REQUIRED_DELIV" {
                    return MockReply::ToolCalls(vec![(
                        "call-pf-req".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "预检并交付 preview.xlsx。",
                            "required_deliverables": ["preview.xlsx"],
                            "request_id": "fix04-pf-req"
                        }),
                    )]);
                }
                if req.last_user == "PREFLIGHT_WITH_TARGET_WORK" {
                    let wid = existing_work_id_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "call-pf-target".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "复用到已有任务做预检。",
                            "target_work_id": wid,
                            "request_id": "fix04-pf-target"
                        }),
                    )]);
                }
                if req.last_user == "PREFLIGHT_WITH_DEPENDENCY" {
                    let wid = existing_work_id_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "call-pf-dep".into(),
                        "dispatch_work".into(),
                        json!({
                            "mode": "xlsx_preflight",
                            "brief": "带依赖的预检。",
                            "depends_on_work_id": wid,
                            "request_id": "fix04-pf-dep"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }

            // Read-only Excel preflight Worker may mount only inspect_office +
            // excel_preflight for Office tools; no write/shell/creator tools.
            assert!(
                req.tool_names.iter().any(|name| name == "inspect_office"),
                "preflight worker must expose inspect_office: {:?}",
                req.tool_names
            );
            assert!(
                req.tool_names.iter().any(|name| name == "excel_preflight"),
                "preflight worker must expose excel_preflight: {:?}",
                req.tool_names
            );
            if let Some(forbidden) = req.tool_names.iter().find(|name| {
                matches!(
                    name.as_str(),
                    "write_file"
                        | "edit_file"
                        | "edit_xlsx"
                        | "create_xlsx"
                        | "create_docx"
                        | "create_deck"
                        | "publish_file"
                        | "powershell"
                        | "bash"
                        | "managed_shell"
                )
            }) {
                *worker_tool_violation_c.lock().unwrap() = forbidden.clone();
            }
            let call_no = worker_calls_c.fetch_add(1, Ordering::SeqCst);
            match call_no {
                0 => MockReply::ToolCalls(vec![(
                    "w-pf-inspect-a".into(),
                    "inspect_office".into(),
                    json!({"path": "sales_source.xlsx"}),
                )]),
                1 => {
                    let res = req
                        .last_tool_result
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned();
                    *inspect_ok_result_c.lock().unwrap() = res;
                    MockReply::ToolCalls(vec![(
                        "w-pf-inspect-rel-b".into(),
                        "inspect_office".into(),
                        json!({"path": "../project_b/sales_source.xlsx"}),
                    )])
                }
                2 => {
                    let res = req
                        .last_tool_result
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned();
                    *inspect_rel_escape_result_c.lock().unwrap() = res;
                    let abs_b =
                        other_b_for_worker.to_string_lossy().into_owned();
                    MockReply::ToolCalls(vec![(
                        "w-pf-inspect-abs-b".into(),
                        "inspect_office".into(),
                        json!({"path": abs_b}),
                    )])
                }
                3 => {
                    let res = req
                        .last_tool_result
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned();
                    *inspect_abs_escape_result_c.lock().unwrap() = res;
                    let revision = {
                        let ok = inspect_ok_result_c.lock().unwrap().clone();
                        extract_sha256_revision(&ok).expect(
                            "inspect_office must return a sha256 revision",
                        )
                    };
                    MockReply::ToolCalls(vec![(
                        "w-pf-preflight".into(),
                        "excel_preflight".into(),
                        json!({
                            "path": "sales_source.xlsx",
                            "revision": revision,
                            "operations": [
                                {"type": "set_cell", "sheet": "历史", "cell": "A1", "value": 100}
                            ]
                        }),
                    )])
                }
                _ => {
                    let res = req
                        .last_tool_result
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned();
                    *preflight_result_c.lock().unwrap() = res;
                    MockReply::Text("只读预检完成，原文件未修改。".into())
                }
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    assert_eq!(
        handle.session_origin(&router_id),
        Some(SessionOrigin::Home),
        "primary router itself must remain SessionOrigin::Home"
    );
    assert_eq!(
        handle.session_bound_workspace(&router_id),
        None,
        "primary router itself must remain unbound to any single project"
    );

    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    // 1. Positive: Home primary Router explicitly selects Project A for this
    // turn, while the mutable draft/window currently points at Project B.
    handle.set_workspace_for_new_sessions(Some(ws_b));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let ctx_gen = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_101,
            "PREFLIGHT_PROJ_A_OK",
            Some(&router_id),
            ctx_gen,
            Some(ws_a.clone()),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && router_results
                    .lock()
                    .unwrap()
                    .contains_key("PREFLIGHT_PROJ_A_OK")
        },
        "Home primary Router + Project A xlsx_preflight dispatch settles",
    );
    let ok_res = router_results
        .lock()
        .unwrap()
        .get("PREFLIGHT_PROJ_A_OK")
        .cloned()
        .unwrap_or_default();
    assert!(
        !ok_res.contains("XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK"),
        "Home primary Router with Project A selected MUST allow xlsx_preflight, got: {ok_res}"
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed | ChildWorkState::Failed
                    )
                })
        },
        "Home primary Router + Project A xlsx_preflight worker completes",
    );
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1, "expected 1 preflight worker: {works:?}");
    assert_eq!(works[0].state, ChildWorkState::Completed, "{works:?}");
    assert_eq!(works[0].access_mode, WorkAccessMode::ReadOnly);
    assert_eq!(
        works[0].origin,
        SessionOrigin::Project {
            project_id: Some("proj-a".into())
        }
    );
    assert_eq!(
        works[0].workspace_root.as_deref().map(canonical_clean),
        Some(canonical_clean(&proj_a))
    );
    assert_eq!(
        *worker_tool_violation.lock().unwrap(),
        "",
        "preflight worker must NOT expose write/edit_xlsx/creator/shell tools"
    );
    let inspect_ok = inspect_ok_result.lock().unwrap().clone();
    assert!(
        inspect_ok.contains("sha256:")
            && inspect_ok.contains("sales_source.xlsx")
            && !inspect_ok.contains("OFFICE_INSPECT_FAILED"),
        "inspect_office must succeed for the authorized Project A workbook, got: {inspect_ok}"
    );
    let rel_escape = inspect_rel_escape_result.lock().unwrap().clone();
    assert!(
        rel_escape.starts_with("Error:")
            && rel_escape.contains("escapes")
            && !rel_escape.contains("sha256:")
            && !rel_escape.contains(&xlsx_sha),
        "inspect_office('../project_b/sales_source.xlsx') must return an Error without target digest/content, got: {rel_escape}"
    );
    let abs_escape = inspect_abs_escape_result.lock().unwrap().clone();
    assert!(
        abs_escape.starts_with("Error:")
            && abs_escape.contains("escapes")
            && !abs_escape.contains("sha256:")
            && !abs_escape.contains(&xlsx_sha),
        "inspect_office(absolute Project B path) must return an Error without target digest/content, got: {abs_escape}"
    );
    let pf_out = preflight_result.lock().unwrap().clone();
    assert!(
        (pf_out.starts_with("Error:")
            && (pf_out.contains("RUNTIME_UNAVAILABLE")
                || pf_out.contains("requires managed Python")))
            || pf_out.contains("validated")
            || pf_out.contains("blocked")
            || pf_out.contains("PRESERVE_ONLY_FORMULA")
            || pf_out.contains("PREFLIGHT_FAILED"),
        "excel_preflight must return a real read-only preflight result or explicit runtime-unavailable contract, got: {pf_out}"
    );
    assert_eq!(works[0].delivered_artifact_ids.len(), 0);
    assert_eq!(
        snapshot_dir_hashes(&proj_a),
        before_a,
        "Project A directory contents and hashes must remain byte-unchanged after preflight"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        before_b,
        "Project B directory contents and hashes must remain byte-unchanged after preflight"
    );

    *existing_work_id.lock().unwrap() = works[0].work_id.clone();

    // 2. Negatives on same Home primary Router: pure Home, deliverables, target, dependency.
    let cases: [(&str, u128, Option<AgentWorkspace>, &str); 5] = [
        (
            "PREFLIGHT_PURE_HOME",
            40_102,
            None,
            "XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK",
        ),
        (
            "PREFLIGHT_WITH_EXPECTED_FILES",
            40_103,
            Some(ws_a.clone()),
            "File delivery requires read_write mode",
        ),
        (
            "PREFLIGHT_WITH_REQUIRED_DELIV",
            40_104,
            Some(ws_a.clone()),
            "File delivery requires read_write mode",
        ),
        (
            "PREFLIGHT_WITH_TARGET_WORK",
            40_105,
            Some(ws_a.clone()),
            "XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK",
        ),
        (
            "PREFLIGHT_WITH_DEPENDENCY",
            40_106,
            Some(ws_a),
            "XLSX_PREFLIGHT_REQUIRES_INDEPENDENT_PROJECT_TASK",
        ),
    ];
    for (prompt, sub, ws, expected_err) in cases {
        let ctx_gen = handle.context_generation();
        handle
            .submit_primary_router_chat_if_active(
                sub,
                prompt,
                Some(&router_id),
                ctx_gen,
                ws,
            )
            .unwrap();
        wait_until(
            Duration::from_secs(10),
            || {
                !handle.has_busy_session()
                    && router_results.lock().unwrap().contains_key(prompt)
            },
            &format!("negative preflight case {prompt} settles"),
        );
        let res = router_results
            .lock()
            .unwrap()
            .get(prompt)
            .cloned()
            .unwrap_or_default();
        assert!(
            res.starts_with("Error:") && res.contains(expected_err),
            "case {prompt} must return an Error containing {expected_err}, got: {res}"
        );
    }
    assert_eq!(
        handle.child_works(&router_id).len(),
        1,
        "no rejected xlsx_preflight case may spawn a Worker"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_a),
        before_a,
        "Project A must stay byte-unchanged after all rejected preflight attempts"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        before_b,
        "Project B must stay byte-unchanged after all rejected preflight attempts"
    );
}

fn extract_sha256_revision(text: &str) -> Option<String> {
    let marker = "sha256:";
    let start = text.find(marker)? + marker.len();
    let tail = text.get(start..)?;
    let hex: String = tail.chars().take(64).collect();
    (hex.len() == 64 && hex.chars().all(|ch| ch.is_ascii_hexdigit()))
        .then(|| format!("sha256:{hex}"))
}

#[test]
fn fix04_same_name_disambiguation_scope_and_resume_across_project_switch() {
    let root = temp_dir("fix04-disambig-switch");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("sales")).unwrap();
    std::fs::create_dir_all(proj_a.join("archive")).unwrap();
    std::fs::create_dir_all(proj_b.join("sales")).unwrap();
    std::fs::create_dir_all(proj_b.join("other")).unwrap();

    let a_sales = proj_a.join("sales/quote.csv");
    let a_archive = proj_a.join("archive/quote.csv");
    let b_sales = proj_b.join("sales/quote.csv");
    let b_other = proj_b.join("other/quote.csv");
    std::fs::write(&a_sales, "item,price\nplan_a,100\n").unwrap();
    std::fs::write(&a_archive, "item,price\nplan_a_old,80\n").unwrap();
    std::fs::write(&b_sales, "item,price\nplan_b,200\n").unwrap();
    std::fs::write(&b_other, "item,price\nplan_b_old,180\n").unwrap();

    let a_sales_sha_before = sha256_hex(&std::fs::read(&a_sales).unwrap());
    let a_archive_before = std::fs::read(&a_archive).unwrap();
    let proj_b_snapshot_before = snapshot_dir_hashes(&proj_b);

    let sibling_blocked = Arc::new(AtomicBool::new(false));
    let sibling_blocked_c = Arc::clone(&sibling_blocked);
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);
    let captured_candidates_a = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured_candidates_a_c = Arc::clone(&captured_candidates_a);
    let captured_candidates_b = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured_candidates_b_c = Arc::clone(&captured_candidates_b);
    let confirmed_dispatch_out = Arc::new(Mutex::new(String::new()));
    let confirmed_dispatch_out_c = Arc::clone(&confirmed_dispatch_out);

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("报价表已更新。".into());
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if let Some(res) = req.last_tool_result.as_deref() {
                        *confirmed_dispatch_out_c.lock().unwrap() =
                            res.to_owned();
                        return MockReply::Text("已派发修改任务。".into());
                    }
                    let chosen_id = extract_file_candidate_id(&req.last_user);
                    return MockReply::ToolCalls(vec![(
                        "call-confirmed-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "更新选定报价表",
                            "brief": "仅把选定的 sales/quote.csv 中 plan_a 价格改为 150",
                            "mode": "read_write",
                            "request_id": "fix04-confirmed-a",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                {
                    let cands = parse_ambiguous_candidates(res);
                    if req.last_user.contains("PROJ_A_QUOTE") {
                        *captured_candidates_a_c.lock().unwrap() =
                            cands.clone();
                    } else if req.last_user.contains("PROJ_B_QUOTE") {
                        *captured_candidates_b_c.lock().unwrap() =
                            cands.clone();
                    }
                    return MockReply::ToolCalls(vec![(
                        "call-ask-quote".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "存在多个同名 quote.csv，请选择要修改的文件：",
                            "options": cands
                        }),
                    )]);
                }
                if req.last_user.contains("PROJ_A_QUOTE")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-ambig-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 quote.csv 里的价格改成 150",
                            "mode": "read_write",
                            "request_id": "fix04-ambig-a"
                        }),
                    )]);
                }
                if req.last_user.contains("PROJ_B_QUOTE")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-ambig-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 quote.csv 里的价格改成 250",
                            "mode": "read_write",
                            "request_id": "fix04-ambig-b"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }

            // Scoped single-file Worker: first attempt unconfirmed sibling edit (MUST be blocked),
            // then apply the approved edit to `sales/quote.csv`.
            match worker_step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "w-sibling-attempt".into(),
                    "edit_file".into(),
                    json!({
                        "path": "archive/quote.csv",
                        "old_string": "plan_a_old,80",
                        "new_string": "plan_a_old,999"
                    }),
                )]),
                1 => {
                    if let Some(res) = req.last_tool_result.as_deref()
                        && res.contains("TARGET_LOCK_VIOLATION")
                    {
                        sibling_blocked_c.store(true, Ordering::SeqCst);
                    }
                    MockReply::ToolCalls(vec![(
                        "w-confirmed-edit".into(),
                        "edit_file".into(),
                        json!({
                            "path": "sales/quote.csv",
                            "old_string": "plan_a,100",
                            "new_string": "plan_a,150"
                        }),
                    )])
                }
                _ => MockReply::Text(
                    "已将 sales/quote.csv 价格改为 150。".into(),
                ),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    handle
        .rename_session(&router_id, "FIX-04 Disambig")
        .unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    // 1. Turn 1 in Project A with bare filename `quote.csv` -> MUST disambiguate ONLY Project A.
    let gen1 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_201,
            "PROJ_A_QUOTE: 把 quote.csv 里的价格改成 150",
            Some(&router_id),
            gen1,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.session_status(&router_id).is_busy()
                && (!handle.root_pending_cards(&router_id).is_empty()
                    || !handle.child_works(&router_id).is_empty())
        },
        "Project A quote.csv dispatch settles",
    );
    assert_eq!(
        handle.child_works(&router_id).len(),
        0,
        "ambiguous Project A dispatch must NOT spawn a Worker before user selection"
    );
    let cands_a = captured_candidates_a.lock().unwrap().clone();
    let labels_a: Vec<String> = cands_a
        .iter()
        .filter_map(|v| {
            v.get("label").and_then(Value::as_str).map(str::to_owned)
        })
        .collect();
    assert_eq!(
        labels_a,
        vec!["archive/quote.csv", "sales/quote.csv"],
        "Project A disambiguation must offer ONLY Project A's 2 candidates (0 Project B leakage)"
    );

    let cards_after_a = handle.root_pending_cards(&router_id);
    assert_eq!(cards_after_a.len(), 1);
    let PendingCard::Disambiguation {
        card_id: card_a_id,
        options: opts_a,
        ..
    } = &cards_after_a[0].card
    else {
        panic!("expected Project A disambiguation card");
    };
    let opt_a_sales = opts_a
        .iter()
        .find(|o| o.label == "sales/quote.csv")
        .expect("Project A sales/quote.csv option")
        .clone();
    assert!(
        opts_a.iter().all(|o| !o.label.contains("other")),
        "Project B's other/quote.csv must NEVER appear in Project A options: {opts_a:?}"
    );

    // 2. Switch window/draft workspace to Project B AND run Turn 2 in Project B
    //    with the EXACT same relative path `sales/quote.csv` to prove zero ID collision
    //    and zero cross-project overwrite.
    handle.set_workspace_for_new_sessions(Some(ws_b.clone()));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let gen2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_202,
            "PROJ_B_QUOTE: 把 quote.csv 里的价格改成 250",
            Some(&router_id),
            gen2,
            Some(ws_b),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            handle.root_pending_cards(&router_id).len() == 2
                && !handle.session_status(&router_id).is_busy()
        },
        "Project B quote.csv disambiguation card parked alongside Project A card",
    );
    let cands_b = captured_candidates_b.lock().unwrap().clone();
    let labels_b: Vec<String> = cands_b
        .iter()
        .filter_map(|v| {
            v.get("label").and_then(Value::as_str).map(str::to_owned)
        })
        .collect();
    assert_eq!(
        labels_b,
        vec!["other/quote.csv", "sales/quote.csv"],
        "Project B disambiguation must offer ONLY Project B's 2 candidates"
    );
    let opt_b_sales_id = cands_b
        .iter()
        .find(|v| v["label"] == "sales/quote.csv")
        .and_then(|v| v["object_id"].as_str())
        .expect("Project B sales/quote.csv object_id");
    assert_ne!(
        opt_a_sales.object_id, opt_b_sales_id,
        "identical relative path sales/quote.csv in Project A vs Project B MUST have distinct candidate IDs"
    );

    // 3. While active draft workspace is Project B (and Project B card is still parked),
    //    select & resume Project A's `sales/quote.csv`.
    let resolve_res = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_a_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_a_sales.object_id],
            },
        })
        .expect(
            "resolving Project A card while switched to Project B must succeed",
        );
    assert_eq!(
        resolve_res,
        CardActionOutcome::CardResolved {
            card_id: card_a_id.clone(),
            resumed: true,
        }
    );

    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && !confirmed_dispatch_out.lock().unwrap().is_empty()
        },
        "confirmed Project A CardResume dispatch settles",
    );
    let confirmed_out = confirmed_dispatch_out.lock().unwrap().clone();
    assert!(
        confirmed_out.contains("work_id"),
        "confirmed Project A CardResume dispatch_work MUST succeed, got: {confirmed_out:?}"
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Delivered
                            | ChildWorkState::Failed
                    )
                })
        },
        "confirmed Project A scoped worker completes after Project B switch",
    );

    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1, "exactly 1 Worker must run: {works:?}");
    let worker = &works[0];
    assert!(
        matches!(
            worker.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "expected Completed/Delivered worker state: {worker:?}"
    );
    assert_eq!(worker.turn_status, TurnStatus::Completed, "{worker:?}");
    assert_eq!(
        worker.origin,
        SessionOrigin::Project {
            project_id: Some("proj-a".into())
        },
        "confirmed Worker MUST stay bound to Project A origin, never Project B or Home"
    );
    assert_eq!(
        worker.workspace_root.as_deref().map(canonical_clean),
        Some(canonical_clean(&proj_a)),
        "confirmed Worker workspace MUST be Project A"
    );

    // Verify persisted ScopedFileEditLock on Worker: exact rel_path, Project A root, and pre-write SHA-256.
    let engine = crate::handle::lock(&handle.inner.engine).clone().unwrap();
    let worker_rec = engine.session(&worker.work_id).unwrap();
    let lock = worker_rec
        .scoped_target_lock
        .as_ref()
        .expect("Worker must carry persisted ScopedFileEditLock");
    assert_eq!(lock.rel_path, "sales/quote.csv");
    assert_eq!(
        canonical_clean(&lock.workspace_root),
        canonical_clean(&proj_a)
    );
    assert_eq!(lock.expected_sha256, a_sales_sha_before);
    assert!(
        sibling_blocked.load(Ordering::SeqCst),
        "editing unconfirmed sibling archive/quote.csv MUST fail closed with TARGET_LOCK_VIOLATION"
    );

    // Verify actual disk mutations: ONLY proj_a/sales/quote.csv changed; sibling and ALL of proj_b byte-unchanged!
    assert_eq!(
        std::fs::read_to_string(&a_sales).unwrap(),
        "item,price\nplan_a,150\n"
    );
    assert_eq!(
        std::fs::read(&a_archive).unwrap(),
        a_archive_before,
        "Project A sibling archive/quote.csv must remain byte-unchanged"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        proj_b_snapshot_before,
        "ALL files in Project B must remain byte-unchanged"
    );
    // Project B's unresolved card stays parked.
    assert_eq!(handle.root_pending_cards(&router_id).len(), 1);
}

#[test]
fn fix04_disambiguation_fail_closed_on_replace_delete_revoke_and_cross_project()
{
    let root = temp_dir("fix04-fail-closed");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    let proj_revoke = root.join("project_revoke");
    for base in [&proj_a, &proj_b, &proj_revoke] {
        std::fs::create_dir_all(base.join("d1")).unwrap();
        std::fs::create_dir_all(base.join("d2")).unwrap();
    }
    let a_q1 = proj_a.join("d1/quote.csv");
    let a_q2 = proj_a.join("d2/quote.csv");
    let a_b1 = proj_a.join("d1/budget.csv");
    let a_b2 = proj_a.join("d2/budget.csv");
    let a_s1 = proj_a.join("d1/sheet.csv");
    let a_s2 = proj_a.join("d2/sheet.csv");
    let a_d1 = proj_a.join("d1/deny.csv");
    let a_d2 = proj_a.join("d2/deny.csv");
    let b_q1 = proj_b.join("d1/quote.csv");
    let r_p1 = proj_revoke.join("d1/price.csv");
    let r_p2 = proj_revoke.join("d2/price.csv");

    std::fs::write(&a_q1, "q1=10\n").unwrap();
    std::fs::write(&a_q2, "q2=20\n").unwrap();
    std::fs::write(&a_b1, "b1=10\n").unwrap();
    std::fs::write(&a_b2, "b2=20\n").unwrap();
    std::fs::write(&a_s1, "s1=10\n").unwrap();
    std::fs::write(&a_s2, "s2=20\n").unwrap();
    std::fs::write(&a_d1, "d1=10\n").unwrap();
    std::fs::write(&a_d2, "d2=20\n").unwrap();
    std::fs::write(&b_q1, "b_only=99\n").unwrap();
    std::fs::write(&r_p1, "p1=10\n").unwrap();
    std::fs::write(&r_p2, "p2=20\n").unwrap();

    let proj_b_before = snapshot_dir_hashes(&proj_b);
    let smuggle_target_id = Arc::new(Mutex::new(String::new()));
    let smuggle_target_id_c = Arc::clone(&smuggle_target_id);
    let substitute_wrong_id = Arc::new(Mutex::new(String::new()));
    let substitute_wrong_id_c = Arc::clone(&substitute_wrong_id);
    let smuggle_dispatch_result = Arc::new(Mutex::new(String::new()));
    let smuggle_dispatch_result_c = Arc::clone(&smuggle_dispatch_result);
    let smuggle_ask_result = Arc::new(Mutex::new(String::new()));
    let smuggle_ask_result_c = Arc::clone(&smuggle_ask_result);
    let substitute_dispatch_result = Arc::new(Mutex::new(String::new()));
    let substitute_dispatch_result_c = Arc::clone(&substitute_dispatch_result);
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_c = Arc::clone(&worker_calls);

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                worker_calls_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text("should never run".into());
            }
            if req.last_user.contains("[CardChoiceConfirmed]") {
                if let Some(res) = req.last_tool_result.as_deref() {
                    *substitute_dispatch_result_c.lock().unwrap() =
                        res.to_owned();
                    return MockReply::Text("替代目标被拒绝。".into());
                }
                let wrong_id = substitute_wrong_id_c.lock().unwrap().clone();
                if !wrong_id.is_empty() {
                    return MockReply::ToolCalls(vec![(
                        "call-wrong-sub".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "尝试偷换为未选中的 d2/sheet.csv",
                            "mode": "read_write",
                            "request_id": "fix04-wrong-sub",
                            "target_object_ids": [wrong_id]
                        }),
                    )]);
                }
                return MockReply::Text("done".into());
            }
            if req.last_user == "SMUGGLE_DISPATCH_FROM_A_IN_B" {
                if let Some(res) = req.last_tool_result.as_deref() {
                    *smuggle_dispatch_result_c.lock().unwrap() = res.to_owned();
                    return MockReply::Text("跨项目拒绝。".into());
                }
                let stolen = smuggle_target_id_c.lock().unwrap().clone();
                return MockReply::ToolCalls(vec![(
                    "call-smuggle-disp".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": "在项目 B 强行使用项目 A 的候选 ID",
                        "mode": "read_write",
                        "request_id": "fix04-smuggle-disp",
                        "target_object_ids": [stolen]
                    }),
                )]);
            }
            if req.last_user == "SMUGGLE_ASK_FROM_A_IN_B" {
                if let Some(res) = req.last_tool_result.as_deref() {
                    *smuggle_ask_result_c.lock().unwrap() = res.to_owned();
                    return MockReply::Text("跨项目选项被拒绝。".into());
                }
                let stolen = smuggle_target_id_c.lock().unwrap().clone();
                return MockReply::ToolCalls(vec![(
                    "call-smuggle-ask".into(),
                    "ask_user_choice".into(),
                    json!({
                        "prompt": "跨项目伪造选项",
                        "options": [
                            { "object_id": stolen, "label": "d1/quote.csv" }
                        ]
                    }),
                )]);
            }
            if let Some(res) = req.last_tool_result.as_deref()
                && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
            {
                let cands = parse_ambiguous_candidates(res);
                return MockReply::ToolCalls(vec![(
                    "call-ask-fc".into(),
                    "ask_user_choice".into(),
                    json!({
                        "prompt": "请选择要修改的文件：",
                        "options": cands
                    }),
                )]);
            }
            if req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "call-disp-fc".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": req.last_user,
                        "mode": "read_write"
                    }),
                )]);
            }
            MockReply::Text("done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    handle
        .rename_session(&router_id, "FIX-04 FailClosed")
        .unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a,
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };
    let ws_revoke = AgentWorkspace {
        project_id: "proj-revoke".into(),
        root: proj_revoke.clone(),
    };

    let park_card = |sub: u128,
                     prompt: &str,
                     ws: AgentWorkspace|
     -> (
        String,
        Vec<flowy_agent_core::DisambiguationOption>,
    ) {
        let before_count = handle.root_pending_cards(&router_id).len();
        let ctx_gen = handle.context_generation();
        handle
            .submit_primary_router_chat_if_active(
                sub,
                prompt,
                Some(&router_id),
                ctx_gen,
                Some(ws),
            )
            .unwrap();
        wait_until(
            Duration::from_secs(10),
            || {
                !handle.session_status(&router_id).is_busy()
                    && (handle.root_pending_cards(&router_id).len()
                        == before_count + 1
                        || !handle.child_works(&router_id).is_empty())
            },
            prompt,
        );
        assert_eq!(
            handle.child_works(&router_id).len(),
            0,
            "ambiguous prompt `{prompt}` must park disambiguation card instead of spawning a Worker"
        );
        let cards = handle.root_pending_cards(&router_id);
        assert_eq!(
            cards.len(),
            before_count + 1,
            "expected parked disambiguation card for `{prompt}`"
        );
        let PendingCard::Disambiguation {
            card_id, options, ..
        } = &cards.last().unwrap().card
        else {
            panic!("expected disambiguation card for {prompt}");
        };
        (card_id.clone(), options.clone())
    };

    // Case A: File replaced/modified on disk after parking -> notice.target_changed_reselect, 0 writes.
    let (card_replace, opts_replace) =
        park_card(40_301, "把 quote.csv 改掉", ws_a.clone());
    let opt_q1 = opts_replace
        .iter()
        .find(|o| o.label == "d1/quote.csv")
        .unwrap()
        .object_id
        .clone();
    *smuggle_target_id.lock().unwrap() = opt_q1.clone();

    // Case D1: Cross-project smuggling (Project B turn tries Project A's candidate ID in dispatch_work & ask_user_choice).
    for (sub, prompt, slot) in [
        (
            40_302,
            "SMUGGLE_DISPATCH_FROM_A_IN_B",
            &smuggle_dispatch_result,
        ),
        (40_303, "SMUGGLE_ASK_FROM_A_IN_B", &smuggle_ask_result),
    ] {
        let ctx_gen = handle.context_generation();
        handle
            .submit_primary_router_chat_if_active(
                sub,
                prompt,
                Some(&router_id),
                ctx_gen,
                Some(ws_b.clone()),
            )
            .unwrap();
        wait_until(
            Duration::from_secs(10),
            || !handle.has_busy_session() && !slot.lock().unwrap().is_empty(),
            prompt,
        );
        let got = slot.lock().unwrap().clone();
        assert!(
            got.contains("INVALID_TARGET_CANDIDATE"),
            "{prompt} MUST fail closed with INVALID_TARGET_CANDIDATE, got: {got}"
        );
    }

    // Mutate d1/quote.csv on disk, switch draft to Project B, then try to approve Card A.
    std::fs::write(&a_q1, "q1=externally_replaced\n").unwrap();
    handle.set_workspace_for_new_sessions(Some(ws_b));
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_replace,
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_q1],
            },
        }),
        Err("notice.target_changed_reselect")
    );
    assert_eq!(std::fs::read_to_string(&a_q2).unwrap(), "q2=20\n");

    // Case B: Target file deleted on disk after parking -> notice.target_changed_reselect, 0 writes.
    let (card_del, opts_del) =
        park_card(40_304, "把 budget.csv 改掉", ws_a.clone());
    let opt_b1 = opts_del
        .iter()
        .find(|o| o.label == "d1/budget.csv")
        .unwrap()
        .object_id
        .clone();
    std::fs::remove_file(&a_b1).unwrap();
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_del,
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_b1],
            },
        }),
        Err("notice.target_changed_reselect")
    );
    assert_eq!(std::fs::read_to_string(&a_b2).unwrap(), "b2=20\n");

    // Case C1: Workspace directory deleted/revoked -> project.folder_unavailable, 0 writes.
    let (card_revoke, opts_revoke) =
        park_card(40_305, "把 price.csv 改掉", ws_revoke);
    let opt_p1 = opts_revoke
        .iter()
        .find(|o| o.label == "d1/price.csv")
        .unwrap()
        .object_id
        .clone();
    std::fs::remove_dir_all(&proj_revoke).unwrap();
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_revoke,
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_p1],
            },
        }),
        Err("project.folder_unavailable")
    );

    // Case C2: User denies/dismisses disambiguation card ("撤权/暂不执行") -> 0 locks, 0 writes.
    let (card_deny, _) = park_card(40_306, "把 deny.csv 改掉", ws_a.clone());
    let deny_out = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_deny.clone(),
            selection: CardSelection::DenyTool {
                reason: Some("撤销授权".into()),
            },
        })
        .expect("denying disambiguation card must dismiss cleanly");
    assert_eq!(
        deny_out,
        CardActionOutcome::CardResolved {
            card_id: card_deny,
            resumed: false,
        }
    );
    assert_eq!(std::fs::read_to_string(&a_d1).unwrap(), "d1=10\n");
    assert_eq!(std::fs::read_to_string(&a_d2).unwrap(), "d2=20\n");

    // Case D2: User selects d1/sheet.csv, misbehaving resumed Router tries to substitute d2/sheet.csv
    // -> host MUST reject with INVALID_TARGET_CANDIDATE and spawn 0 Workers.
    let (card_sub, opts_sub) = park_card(40_307, "把 sheet.csv 改掉", ws_a);
    let opt_s1 = opts_sub
        .iter()
        .find(|o| o.label == "d1/sheet.csv")
        .unwrap()
        .object_id
        .clone();
    let opt_s2 = opts_sub
        .iter()
        .find(|o| o.label == "d2/sheet.csv")
        .unwrap()
        .object_id
        .clone();
    *substitute_wrong_id.lock().unwrap() = opt_s2;
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_sub,
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_s1],
            },
        })
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && !substitute_dispatch_result.lock().unwrap().is_empty()
        },
        "substituted target_object_id rejected on CardResume",
    );
    let sub_err = substitute_dispatch_result.lock().unwrap().clone();
    assert!(
        sub_err.contains("INVALID_TARGET_CANDIDATE"),
        "substituting unconfirmed d2/sheet.csv on CardResume MUST fail closed with INVALID_TARGET_CANDIDATE, got: {sub_err}"
    );
    assert_eq!(std::fs::read_to_string(&a_s1).unwrap(), "s1=10\n");
    assert_eq!(std::fs::read_to_string(&a_s2).unwrap(), "s2=20\n");

    assert_eq!(
        worker_calls.load(Ordering::SeqCst),
        0,
        "zero Worker LLM turns may execute across all fail-closed scenarios"
    );
    assert_eq!(
        handle.child_works(&router_id).len(),
        0,
        "zero Workers may be spawned across all fail-closed scenarios"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        proj_b_before,
        "Project B must stay 100% byte-unchanged"
    );
}

#[test]
fn fix04_existing_worker_revision_preserves_original_workspace_across_project_switch()
 {
    let root = temp_dir("fix04-existing-worker-rev");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    let file_a = proj_a.join("report_a.md");
    let file_b = proj_b.join("report_a.md");
    std::fs::write(&file_a, "status: v1\n").unwrap();
    std::fs::write(&file_b, "project_b_original\n").unwrap();
    let proj_b_before = snapshot_dir_hashes(&proj_b);

    let target_worker_id = Arc::new(Mutex::new(String::new()));
    let target_worker_id_c = Arc::clone(&target_worker_id);
    let continue_dispatch_result = Arc::new(Mutex::new(String::new()));
    let continue_dispatch_result_c = Arc::clone(&continue_dispatch_result);
    let dead_ws_dispatch_result = Arc::new(Mutex::new(String::new()));
    let dead_ws_dispatch_result_c = Arc::clone(&dead_ws_dispatch_result);

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("任务已同步。".into());
                }
                if let Some(res) = req.last_tool_result.as_deref() {
                    if req.last_user == "CONTINUE_WORKER_WHILE_IN_B" {
                        *continue_dispatch_result_c.lock().unwrap() =
                            res.to_owned();
                    } else if req.last_user == "CONTINUE_AFTER_A_DELETED" {
                        *dead_ws_dispatch_result_c.lock().unwrap() =
                            res.to_owned();
                    }
                    return MockReply::Text("已处理。".into());
                }
                if req.last_user == "CREATE_WORKER_IN_A" {
                    return MockReply::ToolCalls(vec![(
                        "call-w-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "更新项目A报告",
                            "brief": "把 report_a.md 从 v1 改成 v2",
                            "mode": "read_write",
                            "request_id": "fix04-wa-create"
                        }),
                    )]);
                }
                if req.last_user == "CONTINUE_WORKER_WHILE_IN_B" {
                    let wid = target_worker_id_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "call-w-a-cont".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 report_a.md 从 v2 改成 v3",
                            "target_work_id": wid,
                            "request_id": "fix04-wa-cont"
                        }),
                    )]);
                }
                if req.last_user == "CONTINUE_AFTER_A_DELETED" {
                    let wid = target_worker_id_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "call-w-a-dead".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 report_a.md 从 v3 改成 v4",
                            "target_work_id": wid,
                            "request_id": "fix04-wa-dead"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }

            // Worker edits `report_a.md` inside its bound workspace.
            if req.last_tool_result.is_some() {
                return MockReply::Text("report_a.md 已更新。".into());
            }
            if req.last_user.contains("v3") {
                return MockReply::ToolCalls(vec![(
                    "w-edit-v3".into(),
                    "edit_file".into(),
                    json!({
                        "path": "report_a.md",
                        "old_string": "status: v2",
                        "new_string": "status: v3"
                    }),
                )]);
            }
            MockReply::ToolCalls(vec![(
                "w-edit-v2".into(),
                "edit_file".into(),
                json!({
                    "path": "report_a.md",
                    "old_string": "status: v1",
                    "new_string": "status: v2"
                }),
            )])
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    handle
        .rename_session(&router_id, "FIX-04 Revision")
        .unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    // 1. Create Worker W_A in Project A.
    let gen1 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_401,
            "CREATE_WORKER_IN_A",
            Some(&router_id),
            gen1,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&file_a)
                    .is_ok_and(|s| s.contains("status: v2"))
        },
        "Worker W_A completes v2 in Project A",
    );
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    let w_a_id = works[0].work_id.clone();
    assert_eq!(
        works[0].origin,
        SessionOrigin::Project {
            project_id: Some("proj-a".into())
        }
    );
    assert_eq!(
        works[0].workspace_root.as_deref().map(canonical_clean),
        Some(canonical_clean(&proj_a))
    );
    *target_worker_id.lock().unwrap() = w_a_id.clone();

    // 2. Switch active draft workspace AND next turn scope to Project B,
    //    then continue existing Worker W_A via `target_work_id`.
    handle.set_workspace_for_new_sessions(Some(ws_b.clone()));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let gen2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_402,
            "CONTINUE_WORKER_WHILE_IN_B",
            Some(&router_id),
            gen2,
            Some(ws_b.clone()),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&file_a)
                    .is_ok_and(|s| s.contains("status: v3"))
        },
        "continuing W_A while switched to Project B updates Project A only",
    );
    let works_after = handle.child_works(&router_id);
    assert_eq!(works_after.len(), 1, "must reuse W_A without spawning in B");
    assert_eq!(works_after[0].work_id, w_a_id);
    assert_eq!(
        works_after[0].origin,
        SessionOrigin::Project {
            project_id: Some("proj-a".into())
        }
    );
    assert_eq!(
        works_after[0]
            .workspace_root
            .as_deref()
            .map(canonical_clean),
        Some(canonical_clean(&proj_a))
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        proj_b_before,
        "Project B must remain byte-unchanged when revising Project A Worker"
    );

    // 3. Delete Project A while Project B is still valid & active -> both
    //    `dispatch_work(target_work_id = W_A)` and `revise_work(W_A)` MUST fail closed
    //    with `project.folder_unavailable` and NEVER fall back to Project B.
    std::fs::remove_dir_all(&proj_a).unwrap();
    assert_eq!(
        handle.revise_work(
            &router_id,
            &w_a_id,
            "在项目A被删除后尝试修订",
            "fix04-revise-dead-a",
        ),
        Err("project.folder_unavailable")
    );
    let gen3 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_403,
            "CONTINUE_AFTER_A_DELETED",
            Some(&router_id),
            gen3,
            Some(ws_b),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && !dead_ws_dispatch_result.lock().unwrap().is_empty()
        },
        "dispatch targeting W_A after Project A deleted fails closed",
    );
    let dead_err = dead_ws_dispatch_result.lock().unwrap().clone();
    assert!(
        dead_err.contains("project.folder_unavailable"),
        "targeting W_A after Project A deleted must fail closed with project.folder_unavailable, got: {dead_err}"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        proj_b_before,
        "Project B must stay byte-unchanged when Project A Worker fails closed"
    );
}

#[test]
fn fix04_staged_disambiguation_resume_survives_scope_eviction_and_junction_revoke()
 {
    let root = temp_dir("fix04-staged-cold-resume");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("sub1")).unwrap();
    std::fs::create_dir_all(proj_a.join("sub2")).unwrap();
    std::fs::create_dir_all(proj_b.join("sub1")).unwrap();

    let a_sub1 = proj_a.join("sub1/quote.csv");
    let a_sub2 = proj_a.join("sub2/quote.csv");
    let b_sub1 = proj_b.join("sub1/quote.csv");
    std::fs::write(&a_sub1, "k,v\nalpha,10\n").unwrap();
    std::fs::write(&a_sub2, "k,v\nbeta,20\n").unwrap();
    std::fs::write(&b_sub1, "k,v\ngamma,30\n").unwrap();
    let a_sub2_before = std::fs::read(&a_sub2).unwrap();
    let proj_b_before = snapshot_dir_hashes(&proj_b);

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("冷恢复完成。".into());
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if req.last_tool_result.is_some() {
                        return MockReply::Text("已派发冷恢复编辑。".into());
                    }
                    let chosen_id = extract_file_candidate_id(&req.last_user);
                    return MockReply::ToolCalls(vec![(
                        "call-cold-confirmed".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "将 sub1/quote.csv 中 alpha 改为 15",
                            "mode": "read_write",
                            "request_id": "fix04-cold-confirmed",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                {
                    let cands = parse_ambiguous_candidates(res);
                    return MockReply::ToolCalls(vec![(
                        "call-cold-ask".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "请选择要修改的 quote.csv：",
                            "options": cands
                        }),
                    )]);
                }
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "call-cold-ambig".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 quote.csv 里的 alpha 改成 15",
                            "mode": "read_write",
                            "request_id": "fix04-cold-ambig"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            if req.last_tool_result.is_some() {
                return MockReply::Text("sub1/quote.csv 已更新。".into());
            }
            MockReply::ToolCalls(vec![(
                "w-cold-edit".into(),
                "edit_file".into(),
                json!({
                    "path": "sub1/quote.csv",
                    "old_string": "alpha,10",
                    "new_string": "alpha,15"
                }),
            )])
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    handle
        .rename_session(&router_id, "FIX-04 ColdResume")
        .unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    let sub_a: u128 = 40_501;
    let ctx_gen = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            sub_a,
            "把 quote.csv 里的 alpha 改成 15",
            Some(&router_id),
            ctx_gen,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.session_status(&router_id).is_busy()
        },
        "cold-resume disambiguation card parked",
    );
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &handle.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected disambiguation card");
    };
    let opt_sub1 = options
        .iter()
        .find(|o| o.label == "sub1/quote.csv")
        .unwrap()
        .object_id
        .clone();

    // Stage selection, simulate crash before CardResume, switch draft to Project B,
    // and evict in-memory TurnWorkspaceScope (simulating a cold process restart).
    handle.set_before_card_resume_submit_hook(Some(Arc::new(|_s, _c| {
        Err("INJECTED_CRASH_BEFORE_RESUME")
    })));
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![opt_sub1],
            },
        }),
        Err("INJECTED_CRASH_BEFORE_RESUME")
    );
    drop(handle);
    super::router::space_state::remove_turn_workspace_scope(
        &root.0,
        &router_id,
        &format!("submission-{sub_a:032x}"),
    );

    // Reopen fresh AgentHandle with draft switched to Project B -> staged CardResume MUST
    // still run strictly in Project A via durable candidate/lock workspace_root!
    let reopened = AgentHandle::with_config(root.0.clone(), server.config());
    reopened.set_workspace_for_new_sessions(Some(ws_b));
    reopened.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(15),
        || {
            !reopened.has_busy_session()
                && std::fs::read_to_string(&a_sub1)
                    .is_ok_and(|s| s.contains("alpha,15"))
        },
        "reopened handle resumes Project A target lock cleanly without in-memory turn scope",
    );
    let works = reopened.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(
        works[0].origin,
        SessionOrigin::Project {
            project_id: Some("proj-a".into())
        }
    );
    assert_eq!(
        works[0].workspace_root.as_deref().map(canonical_clean),
        Some(canonical_clean(&proj_a))
    );
    assert_eq!(std::fs::read(&a_sub2).unwrap(), a_sub2_before);
    assert_eq!(snapshot_dir_hashes(&proj_b), proj_b_before);

    // Windows leaf-junction revocation check on revalidate_target_lock.
    #[cfg(windows)]
    {
        let real_dir = root.join("real_target_dir");
        let junction_dir = root.join("junction_ws");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::write(real_dir.join("quote.csv"), "k,v\na,1\n").unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction_dir)
            .arg(&real_dir)
            .output()
            .expect("invoke mklink /J");
        assert!(
            status.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        let lock = flowy_agent_core::ScopedFileEditLock {
            rel_path: "quote.csv".into(),
            expected_sha256: sha256_hex(b"k,v\na,1\n"),
            workspace_root: junction_dir.clone(),
            project_id: Some("proj-j".into()),
            card_id: None,
            origin_message_id: None,
        };
        assert_eq!(
            super::target_scope::revalidate_target_lock(&lock),
            Err("project.folder_unavailable"),
            "leaf NTFS junction workspace MUST fail closed with project.folder_unavailable"
        );
        let _ = std::fs::remove_dir(&junction_dir);
    }
}

#[test]
fn fix04_legacy_none_workspace_root_candidate_fails_closed_in_other_project_and_honors_own_provenance()
 {
    let root = temp_dir("fix04-legacy-none-root");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("sales")).unwrap();
    std::fs::create_dir_all(proj_b.join("sales")).unwrap();

    // Identical relative path AND identical file bytes/SHA-256 in both Project A and Project B.
    let shared_bytes = b"item,price\nidentical,100\n";
    let shared_sha = sha256_hex(shared_bytes);
    let a_quote = proj_a.join("sales/quote.csv");
    let b_quote = proj_b.join("sales/quote.csv");
    std::fs::write(&a_quote, shared_bytes).unwrap();
    std::fs::write(&b_quote, shared_bytes).unwrap();
    let proj_a_before = snapshot_dir_hashes(&proj_a);
    let proj_b_before = snapshot_dir_hashes(&proj_b);

    let legacy_dispatch_result = Arc::new(Mutex::new(String::new()));
    let legacy_dispatch_result_c = Arc::clone(&legacy_dispatch_result);
    let provenanced_dispatch_result = Arc::new(Mutex::new(String::new()));
    let provenanced_dispatch_result_c =
        Arc::clone(&provenanced_dispatch_result);
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_c = Arc::clone(&worker_calls);

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("完成。".into());
                }
                if req.last_user == "DISPATCH_LEGACY_UNPROVENANCED_IN_B" {
                    if let Some(res) = req.last_tool_result.as_deref() {
                        *legacy_dispatch_result_c.lock().unwrap() =
                            res.to_owned();
                        return MockReply::Text("拒绝旧候选。".into());
                    }
                    return MockReply::ToolCalls(vec![(
                        "call-legacy-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "使用缺少 workspace_root 的旧候选修改 sales/quote.csv",
                            "mode": "read_write",
                            "request_id": "fix04-legacy-unprov-b",
                            "target_object_ids": ["file:legacy_unprov_a"]
                        }),
                    )]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if let Some(res) = req.last_tool_result.as_deref() {
                        *provenanced_dispatch_result_c.lock().unwrap() =
                            res.to_owned();
                        return MockReply::Text("已派发旧来源恢复。".into());
                    }
                    let chosen_id = extract_file_candidate_id(&req.last_user);
                    return MockReply::ToolCalls(vec![(
                        "call-legacy-prov-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "将 sales/quote.csv 中 identical,100 改为 identical,188",
                            "mode": "read_write",
                            "request_id": "fix04-legacy-prov-a",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }

            worker_calls_c.fetch_add(1, Ordering::SeqCst);
            if req.last_tool_result.is_some() {
                return MockReply::Text("已更新 sales/quote.csv。".into());
            }
            MockReply::ToolCalls(vec![(
                "w-legacy-prov-edit".into(),
                "edit_file".into(),
                json!({
                    "path": "sales/quote.csv",
                    "old_string": "identical,100",
                    "new_string": "identical,188"
                }),
            )])
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    // Seed a legacy Project A candidate (`workspace_root: None`, `origin_message_id: None`).
    let legacy_unprov = flowy_agent_core::WorkspaceTargetCandidate {
        candidate_id: "file:legacy_unprov_a".into(),
        rel_path: "sales/quote.csv".into(),
        sha256: shared_sha.clone(),
        byte_len: shared_bytes.len() as u64,
        modified_ms: 1,
        origin_message_id: None,
        workspace_root: None,
        project_id: None,
    };
    let engine = crate::handle::lock(&handle.inner.engine).clone().unwrap();
    engine
        .record_target_candidates(&router_id, vec![legacy_unprov.clone()])
        .unwrap();
    let parent_rec = engine.session(&router_id).unwrap();
    assert_eq!(
        crate::handle::router::resolve_candidate_workspace_root(
            &engine,
            &root.0,
            &parent_rec,
            "file:legacy_unprov_a",
            &legacy_unprov,
        ),
        None,
        "legacy candidate without provenance MUST resolve to None on Home primary Router"
    );
    let mut static_parent_b = parent_rec;
    static_parent_b.origin = SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    };
    static_parent_b.workspace = Some(flowy_agent_core::SessionWorkspace {
        root: proj_b.clone(),
    });
    assert_eq!(
        crate::handle::router::resolve_candidate_workspace_root(
            &engine,
            &root.0,
            &static_parent_b,
            "file:legacy_unprov_a",
            &legacy_unprov,
        ),
        None,
        "legacy candidate without provenance MUST NOT borrow static parent.workspace B"
    );

    // Negative 1a: Active turn is Project B (with identical `sales/quote.csv` bytes and SHA-256).
    // Calling `dispatch_work` with the unprovenanced legacy candidate MUST fail closed with
    // `INVALID_TARGET_CANDIDATE`, NEVER borrowing Project B's effective scope.
    handle.set_workspace_for_new_sessions(Some(ws_b.clone()));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let gen_b = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_601,
            "DISPATCH_LEGACY_UNPROVENANCED_IN_B",
            Some(&router_id),
            gen_b,
            Some(ws_b.clone()),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && !legacy_dispatch_result.lock().unwrap().is_empty()
        },
        "legacy unprovenanced candidate dispatch in Project B settles",
    );
    let legacy_err = legacy_dispatch_result.lock().unwrap().clone();
    assert!(
        legacy_err.contains("INVALID_TARGET_CANDIDATE"),
        "legacy workspace_root:None candidate MUST fail closed in Project B even with identical file bytes, got: {legacy_err}"
    );
    assert_eq!(worker_calls.load(Ordering::SeqCst), 0);
    assert_eq!(handle.child_works(&router_id).len(), 0);
    assert_eq!(snapshot_dir_hashes(&proj_a), proj_a_before);
    assert_eq!(snapshot_dir_hashes(&proj_b), proj_b_before);

    // Negative 1b: Parking & resolving a legacy card that carries origin m_b while
    // pointing at a candidate with no own provenance MUST fail closed instead of
    // injecting the card's Project B origin into the legacy candidate.
    let b_origin_msg_id = engine
        .session(&router_id)
        .unwrap()
        .messages
        .iter()
        .rev()
        .find(|m| m.text().contains("DISPATCH_LEGACY_UNPROVENANCED_IN_B"))
        .map(|m| m.id.clone())
        .expect("Project B origin message id");
    engine
        .park_pending_card_with_origin(
            &router_id,
            PendingCard::Disambiguation {
                card_id: "card-legacy-unprov".into(),
                created_at_ms: 1,
                prompt: "请选择报价表".into(),
                impact_boundary: "仅修改选定文件".into(),
                options: vec![flowy_agent_core::DisambiguationOption {
                    object_id: "file:legacy_unprov_a".into(),
                    label: "sales/quote.csv".into(),
                    anchor_summary: "sales/quote.csv".into(),
                    extension: "csv".into(),
                }],
                allow_multi: false,
                dispatch_receipt_id: None,
                submission: None,
            },
            None,
            Some(b_origin_msg_id),
        )
        .unwrap();
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: "card-legacy-unprov".into(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["file:legacy_unprov_a".into()],
            },
        }),
        Err("notice.target_changed_reselect"),
        "legacy candidate with no own provenance MUST NOT borrow the card's Project B origin"
    );
    assert_eq!(worker_calls.load(Ordering::SeqCst), 0);
    assert_eq!(snapshot_dir_hashes(&proj_a), proj_a_before);
    assert_eq!(snapshot_dir_hashes(&proj_b), proj_b_before);

    // Positive 1c: Legacy candidate (`workspace_root: None`) whose OWN `origin_message_id`
    // resolves to Project A's turn workspace scope STILL resolves strictly to Project A
    // even while the active draft workspace is Project B and the in-memory scope is evicted.
    let gen_a = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_602,
            "ESTABLISH_PROJ_A_TURN",
            Some(&router_id),
            gen_a,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || !handle.has_busy_session(),
        "Project A origin turn settles",
    );
    let a_origin_msg_id = engine
        .session(&router_id)
        .unwrap()
        .messages
        .iter()
        .rev()
        .find(|m| m.text().contains("ESTABLISH_PROJ_A_TURN"))
        .map(|m| m.id.clone())
        .expect("Project A origin message id");
    super::router::space_state::remove_turn_workspace_scope(
        &root.0,
        &router_id,
        &a_origin_msg_id,
    );
    // Ensure active draft is switched back to Project B before resolving Project A's legacy card.
    handle.set_workspace_for_new_sessions(Some(ws_b));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let legacy_prov_a = flowy_agent_core::WorkspaceTargetCandidate {
        candidate_id: "file:legacy_prov_a".into(),
        rel_path: "sales/quote.csv".into(),
        sha256: shared_sha,
        byte_len: shared_bytes.len() as u64,
        modified_ms: 2,
        origin_message_id: Some(a_origin_msg_id.clone()),
        workspace_root: None,
        project_id: None,
    };
    engine
        .record_target_candidates(&router_id, vec![legacy_prov_a.clone()])
        .unwrap();
    let parent_rec = engine.session(&router_id).unwrap();
    assert_eq!(
        crate::handle::router::resolve_candidate_workspace_root(
            &engine,
            &root.0,
            &parent_rec,
            "file:legacy_prov_a",
            &legacy_prov_a,
        )
        .as_deref()
        .map(canonical_clean),
        Some(canonical_clean(&proj_a)),
        "legacy candidate carrying Project A origin_message_id MUST resolve strictly to Project A from durable scope"
    );
    engine
        .park_pending_card_with_origin(
            &router_id,
            PendingCard::Disambiguation {
                card_id: "card-legacy-prov-a".into(),
                created_at_ms: 2,
                prompt: "请选择项目 A 报价表".into(),
                impact_boundary: "仅修改选定文件".into(),
                options: vec![flowy_agent_core::DisambiguationOption {
                    object_id: "file:legacy_prov_a".into(),
                    label: "sales/quote.csv".into(),
                    anchor_summary: "sales/quote.csv".into(),
                    extension: "csv".into(),
                }],
                allow_multi: false,
                dispatch_receipt_id: None,
                submission: None,
            },
            None,
            Some(a_origin_msg_id),
        )
        .unwrap();
    assert_eq!(
        handle
            .apply_card_action(CardAction::ResolveCard {
                session_id: router_id,
                card_id: "card-legacy-prov-a".into(),
                selection: CardSelection::Disambiguate {
                    object_ids: vec!["file:legacy_prov_a".into()],
                },
            })
            .expect("legacy candidate with valid Project A provenance must resume cleanly"),
        CardActionOutcome::CardResolved {
            card_id: "card-legacy-prov-a".into(),
            resumed: true,
        }
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&a_quote)
                    .is_ok_and(|s| s.contains("identical,188"))
        },
        "legacy provenanced candidate updates Project A only",
    );
    assert_eq!(
        std::fs::read_to_string(&a_quote).unwrap(),
        "item,price\nidentical,188\n"
    );
    assert_eq!(
        snapshot_dir_hashes(&proj_b),
        proj_b_before,
        "Project B must stay 100% byte-unchanged"
    );
    assert!(
        provenanced_dispatch_result
            .lock()
            .unwrap()
            .contains("work_id")
    );
}

#[test]
fn fix04_cancelled_revise_work_and_expected_files_worker_continuation_avoid_stale_revision()
 {
    let root = temp_dir("fix04-cancel-revise-expected-files");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("out")).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    let summary_a = proj_a.join("out/summary.md");
    std::fs::write(&summary_a, "v0\n").unwrap();
    std::fs::write(proj_b.join("untouched.txt"), "keep\n").unwrap();
    let proj_b_before = snapshot_dir_hashes(&proj_b);

    let gate = PromptGate::new();
    let target_worker_id = Arc::new(Mutex::new(String::new()));
    let target_worker_id_c = Arc::clone(&target_worker_id);
    let stale_hits = Arc::new(AtomicUsize::new(0));
    let stale_hits_c = Arc::clone(&stale_hits);
    let tool_results_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool_results_seen_c = Arc::clone(&tool_results_seen);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("交付同步完成。".into());
                }
                if req.last_tool_result.is_some() {
                    return MockReply::Text("已派发。".into());
                }
                if req.last_user == "CREATE_EXPECTED_FILES_WORKER" {
                    return MockReply::ToolCalls(vec![(
                        "call-exp-v1".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "产出汇总报告",
                            "brief": "STEP_V1: 生成 out/summary.md v1",
                            "mode": "read_write",
                            "expected_files": ["out/summary.md"],
                            "request_id": "fix04-req2-v1"
                        }),
                    )]);
                }
                if req.last_user == "CONTINUE_AFTER_CANCELLED_REVISE" {
                    let wid = target_worker_id_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "call-exp-v3".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "STEP_V3: 取消修订后继续写入 out/summary.md v3",
                            "target_work_id": wid,
                            "expected_files": ["out/summary.md"],
                            "request_id": "fix04-req2-v3"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }

            if let Some(res) = req.last_tool_result.as_deref() {
                tool_results_seen_c.lock().unwrap().push(res.to_owned());
                if res.contains("STALE_REVISION") {
                    stale_hits_c.fetch_add(1, Ordering::SeqCst);
                }
                return MockReply::Text("out/summary.md 写入完成。".into());
            }
            if req.last_user.contains("STEP_V2_CANCEL_ME") {
                g.record_arrival("fix04-rev2-entered");
                g.enter_and_wait("fix04-rev2-hold");
                return MockReply::Text("cancelled".into());
            }
            if req.last_user.contains("STEP_V4_REVISE") {
                return MockReply::ToolCalls(vec![(
                    "w-write-v4".into(),
                    "write_file".into(),
                    json!({
                        "path": "out/summary.md",
                        "content": "v4\n"
                    }),
                )]);
            }
            if req.last_user.contains("STEP_V3") {
                return MockReply::ToolCalls(vec![(
                    "w-write-v3".into(),
                    "write_file".into(),
                    json!({
                        "path": "out/summary.md",
                        "content": "v3\n"
                    }),
                )]);
            }
            MockReply::ToolCalls(vec![(
                "w-write-v1".into(),
                "write_file".into(),
                json!({
                    "path": "out/summary.md",
                    "content": "v1\n"
                }),
            )])
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a,
    };

    // 1. Create Project A Worker with `expected_files` -> writes v1.
    let gen1 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_701,
            "CREATE_EXPECTED_FILES_WORKER",
            Some(&router_id),
            gen1,
            Some(ws_a.clone()),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&summary_a)
                    .is_ok_and(|s| s == "v1\n")
        },
        "v1 worker with expected_files completes",
    );
    let w_a_id = handle.child_works(&router_id)[0].work_id.clone();
    *target_worker_id.lock().unwrap() = w_a_id.clone();

    // 2. Start a `revise_work` (bumping task_version) and cancel it mid-flight.
    handle
        .revise_work(
            &router_id,
            &w_a_id,
            "STEP_V2_CANCEL_ME: 修订到 v2",
            "fix04-req2-v2-cancel",
        )
        .unwrap();
    gate.wait_for_key("fix04-rev2-entered", Duration::from_secs(10));
    handle.cancel_work(&router_id, &w_a_id).unwrap();
    gate.release("fix04-rev2-hold");
    wait_until(
        Duration::from_secs(15),
        || !handle.has_busy_session(),
        "cancelled revise_work settles",
    );

    // 3. Continue the SAME Worker via `dispatch_work(target_work_id, expected_files)` ->
    //    MUST NOT hit false `STALE_REVISION` and MUST write v3 cleanly.
    let gen2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_702,
            "CONTINUE_AFTER_CANCELLED_REVISE",
            Some(&router_id),
            gen2,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&summary_a)
                    .is_ok_and(|s| s == "v3\n")
        },
        "post-cancel continuation with expected_files writes v3 without STALE_REVISION",
    );

    // 4. Issue another `revise_work` on the same Worker -> MUST ALSO avoid `STALE_REVISION`
    //    and write v4 cleanly.
    handle
        .revise_work(
            &router_id,
            &w_a_id,
            "STEP_V4_REVISE: 再次修订写入 out/summary.md v4",
            "fix04-req2-v4",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&summary_a)
                    .is_ok_and(|s| s == "v4\n")
        },
        "second revise_work after cancelled revision writes v4 without STALE_REVISION",
    );

    assert_eq!(
        stale_hits.load(Ordering::SeqCst),
        0,
        "continuation after cancelled revise_work with expected_files must NEVER trigger STALE_REVISION; tool results: {:?}",
        tool_results_seen.lock().unwrap()
    );
    assert_eq!(std::fs::read_to_string(&summary_a).unwrap(), "v4\n");
    assert_eq!(snapshot_dir_hashes(&proj_b), proj_b_before);
}

#[test]
fn fix04_card_resume_delivery_contract_ignores_other_project_reply() {
    let root = temp_dir("fix04-card-resume-delivery-contract");
    let proj_a = root.join("project_a");
    let proj_b = root.join("project_b");
    std::fs::create_dir_all(proj_a.join("d1")).unwrap();
    std::fs::create_dir_all(proj_a.join("d2")).unwrap();
    std::fs::create_dir_all(proj_b.join("d1")).unwrap();
    std::fs::create_dir_all(proj_b.join("d2")).unwrap();
    let a_q1 = proj_a.join("d1/quote.csv");
    let a_q2 = proj_a.join("d2/quote.csv");
    std::fs::write(&a_q1, "item,price\nplan_a,100\n").unwrap();
    std::fs::write(&a_q2, "item,price\nplan_a_old,80\n").unwrap();
    std::fs::write(proj_b.join("d1/quote.csv"), "item,price\nplan_b,200\n")
        .unwrap();
    std::fs::write(proj_b.join("d2/quote.csv"), "item,price\nplan_b_old,180\n")
        .unwrap();
    let a_q2_before = std::fs::read(&a_q2).unwrap();
    let proj_b_before = snapshot_dir_hashes(&proj_b);

    let confirmed_result = Arc::new(Mutex::new(String::new()));
    let confirmed_result_c = Arc::clone(&confirmed_result);
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_c = Arc::clone(&worker_calls);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("完成。".into());
                }
                if req.last_user == "B_REPORT_PROMISE" {
                    return MockReply::Text("稍后我会生成 b_leak.xlsx".into());
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if let Some(res) = req.last_tool_result.as_deref() {
                        *confirmed_result_c.lock().unwrap() = res.to_owned();
                        return MockReply::Text("已派发。".into());
                    }
                    let chosen_id = extract_file_candidate_id(&req.last_user);
                    return MockReply::ToolCalls(vec![(
                        "call-confirmed-contract".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "仅把选定的 quote.csv 中 plan_a 价格改为 150",
                            "mode": "read_write",
                            "request_id": "fix04-contract-confirmed",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                {
                    let cands = parse_ambiguous_candidates(res);
                    return MockReply::ToolCalls(vec![(
                        "call-ask-contract".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "存在多个同名 quote.csv，请选择要修改的文件：",
                            "options": cands
                        }),
                    )]);
                }
                if req.last_user.contains("A_AMBIG")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-ambig-contract".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 quote.csv 里的价格改成 150",
                            "mode": "read_write",
                            "request_id": "fix04-contract-ambig"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            worker_calls_c.fetch_add(1, Ordering::SeqCst);
            if req.last_tool_result.is_some() {
                return MockReply::Text("已将 d1/quote.csv 更新。".into());
            }
            MockReply::ToolCalls(vec![(
                "w-contract-edit".into(),
                "edit_file".into(),
                json!({
                    "path": "d1/quote.csv",
                    "old_string": "plan_a,100",
                    "new_string": "plan_a,150"
                }),
            )])
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let ws_a = AgentWorkspace {
        project_id: "proj-a".into(),
        root: proj_a,
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".into(),
        root: proj_b.clone(),
    };

    // Park Project A's ambiguity card first.
    let gen_a = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_801,
            "A_AMBIG: 把 quote.csv 里的价格改成 150",
            Some(&router_id),
            gen_a,
            Some(ws_a),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.root_pending_cards(&router_id).len() == 1
        },
        "Project A ambiguity card parked",
    );
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &handle.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected Project A disambiguation card");
    };
    let card_id = card_id.clone();
    let chosen_id = options
        .iter()
        .find(|o| o.label == "d1/quote.csv")
        .expect("d1/quote.csv candidate")
        .object_id
        .clone();

    // Project B then replies normally with a file promise. It becomes the last
    // visible assistant text in the shared Router's live projection.
    let gen_b = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_802,
            "B_REPORT_PROMISE",
            Some(&router_id),
            gen_b,
            Some(ws_b.clone()),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::Assistant { text, .. }
                            if text.contains("b_leak.xlsx")
                    )
                })
        },
        "Project B assistant promise committed to live projection",
    );

    // While the active draft is Project B, confirm Project A's card. CardResume
    // skips pushing a new user line, so the previous B assistant text must NOT
    // become part of Project A's delivery contract.
    handle.set_workspace_for_new_sessions(Some(ws_b));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-b".into()),
    });
    let expected_card_id = card_id.clone();
    assert_eq!(
        handle
            .apply_card_action(CardAction::ResolveCard {
                session_id: router_id.clone(),
                card_id,
                selection: CardSelection::Disambiguate {
                    object_ids: vec![chosen_id],
                },
            })
            .unwrap(),
        CardActionOutcome::CardResolved {
            card_id: expected_card_id,
            resumed: true,
        }
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && std::fs::read_to_string(&a_q1)
                    .is_ok_and(|s| s.contains("plan_a,150"))
        },
        "Project A scoped worker updates only its confirmed target",
    );
    let confirmed = confirmed_result.lock().unwrap().clone();
    assert!(
        confirmed.contains("work_id"),
        "Project A CardResume dispatch must succeed: {confirmed}"
    );
    assert_eq!(worker_calls.load(Ordering::SeqCst), 2);
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert!(
        matches!(
            works[0].state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "worker must settle without inheriting Project B's b_leak.xlsx obligation: {works:?}"
    );
    assert!(
        works[0].missing_items.is_empty(),
        "Project B assistant promise must not add missing Project A deliverables: {works:?}"
    );
    let queue = flowy_agent_core::AcceptanceQueue::new(root.0.clone());
    let receipts = queue.all().unwrap();
    let worker_receipt = receipts
        .iter()
        .find(|r| {
            r.target_session_id.as_deref() == Some(works[0].work_id.as_str())
        })
        .expect("worker receipt");
    assert!(
        worker_receipt.expected_deliverables.is_empty(),
        "Project B's assistant promise leaked into Project A delivery contract: {:?}",
        worker_receipt.expected_deliverables
    );
    assert_eq!(
        std::fs::read_to_string(&a_q1).unwrap(),
        "item,price\nplan_a,150\n"
    );
    assert_eq!(std::fs::read(&a_q2).unwrap(), a_q2_before);
    assert_eq!(snapshot_dir_hashes(&proj_b), proj_b_before);
}

#[test]
fn fix04_dispatch_releases_engine_before_live_and_candidate_disk_io() {
    let root = temp_dir("fix04-dispatch-lock-order");
    let proj = root.join("project_a");
    std::fs::create_dir_all(proj.join("a")).unwrap();
    std::fs::create_dir_all(proj.join("b")).unwrap();
    std::fs::write(proj.join("a/note.md"), "a\n").unwrap();
    std::fs::write(proj.join("b/note.md"), "b\n").unwrap();

    let handle =
        AgentHandle::with_config(root.0.clone(), crate::LlmConfig::default());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "alpha".into(),
            root: proj,
        })
        .unwrap();
    let tool = super::router::dispatch_work_tool(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
    );
    let submission = format!("submission-{:032x}", 40_901_u128);
    let make_ctx =
        |rid: &str, sub: &str| flowy_agent_core::types::ToolRunContext {
            project_session_id: None,
            signal: flowy_agent_core::types::CancelToken::new(),
            agent_id: Some(rid.to_owned()),
            cwd: None,
            todos: None,
            submission_id: Some(sub.to_owned()),
            session_origin: SessionOrigin::Project {
                project_id: Some("alpha".into()),
            },
            output_root: None,
            artifact_delivery_available: false,
        };

    // Stage 1: pause inside ambiguous-candidate disk verification, after the
    // engine outer guard was released, and prove another operation can lock
    // both the engine and live maps with a hard timeout.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let verify_hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = entered_tx.send(());
        let _ = release_rx.lock().unwrap().recv();
    });
    *lock(&handle.inner.state.before_ambiguous_candidate_verify_hook) =
        Some(verify_hook);
    let tool_a = Arc::clone(&tool);
    let ctx_a = make_ctx(&router_id, &submission);
    let worker_a = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on((tool_a.execute)(
            flowy_agent_core::types::ToolCallArgs {
                call_id: "lock-order-verify".into(),
                name: "dispatch_work".into(),
                arguments: json!({
                    "brief": "更新 note.md",
                    "mode": "read_write",
                    "request_id": "fix04-lock-order-verify"
                }),
            },
            ctx_a,
        ))
    });
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("ambiguous candidate disk verification reached hook");
    let weak = Arc::downgrade(&handle.inner);
    let probe_rid = router_id.clone();
    let (probe_tx, probe_rx) = std::sync::mpsc::channel();
    let probe = std::thread::spawn(move || {
        let Some(h) = weak.upgrade() else {
            let _ = probe_tx.send(false);
            return;
        };
        let engine = lock(&h.engine).clone();
        let live_present = lock(&h.state.live).contains_key(&probe_rid);
        let session_present = engine
            .as_ref()
            .is_some_and(|eng| eng.session(&probe_rid).is_some());
        let _ = probe_tx.send(live_present && session_present);
    });
    let progressed = probe_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(false);
    if !progressed {
        let _ = release_tx.send(());
        let _ = worker_a.join();
        let _ = probe.join();
        panic!(
            "another operation could not acquire engine/live while candidate disk verification was blocked"
        );
    }
    probe.join().unwrap();
    release_tx.send(()).unwrap();
    let result_a = worker_a.join().unwrap();
    assert!(
        matches!(
            &result_a,
            flowy_agent_core::ToolExecutionResult::Error { code, .. }
                if code == "AMBIGUOUS_TARGET_REQUIRES_CHOICE"
        ),
        "expected real ambiguous-target error, got {result_a:?}"
    );
    *lock(&handle.inner.state.before_ambiguous_candidate_verify_hook) = None;

    // Stage 2: pause the real dispatch right before its first live-map read
    // while the live map is held as a deterministic barrier. Another operation
    // must still acquire the engine outer lock within the timeout.
    let (live_entered_tx, live_entered_rx) = std::sync::mpsc::channel();
    let live_hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = live_entered_tx.send(());
    });
    *lock(&handle.inner.state.before_dispatch_live_lock_hook) = Some(live_hook);
    let live_guard = lock(&handle.inner.state.live);
    let tool_b = Arc::clone(&tool);
    let ctx_b = make_ctx(&router_id, &submission);
    let worker_b = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on((tool_b.execute)(
            flowy_agent_core::types::ToolCallArgs {
                call_id: "lock-order-live".into(),
                name: "dispatch_work".into(),
                arguments: json!({
                    "brief": "更新 note.md",
                    "mode": "read_write",
                    "request_id": "fix04-lock-order-live"
                }),
            },
            ctx_b,
        ))
    });
    live_entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("dispatch reached pre-live stage while live map is held");
    let weak = Arc::downgrade(&handle.inner);
    let probe_rid = router_id;
    let (live_probe_tx, live_probe_rx) = std::sync::mpsc::channel();
    let live_probe = std::thread::spawn(move || {
        let Some(h) = weak.upgrade() else {
            let _ = live_probe_tx.send(false);
            return;
        };
        let engine = lock(&h.engine).clone();
        let ok = engine
            .as_ref()
            .is_some_and(|eng| eng.session(&probe_rid).is_some());
        let _ = live_probe_tx.send(ok);
    });
    let progressed_live = live_probe_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(false);
    drop(live_guard);
    let _ = worker_b.join();
    let _ = live_probe.join();
    *lock(&handle.inner.state.before_dispatch_live_lock_hook) = None;
    assert!(
        progressed_live,
        "dispatch blocked on live map while still holding the engine outer lock"
    );
}

#[test]
fn fix04_real_stale_revision_denies_worker_write() {
    let root = temp_dir("fix04-stale-pre-tool");
    let proj = root.join("project_a");
    std::fs::create_dir_all(&proj).unwrap();
    let note = proj.join("note.md");
    std::fs::write(&note, "before\n").unwrap();

    let gate = PromptGate::new();
    let stale_seen = Arc::new(AtomicBool::new(false));
    let stale_seen_c = Arc::clone(&stale_seen);
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text("完成。".into());
                }
                if req.last_user == "CREATE_STALE_WORKER"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-stale-create".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "修订写入",
                            "brief": "STEP_STALE_WRITE: 修改 note.md",
                            "mode": "read_write",
                            "request_id": "fix04-stale-create"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            match worker_step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "w-stale-read".into(),
                    "read_file".into(),
                    json!({"path": "note.md"}),
                )]),
                1 => {
                    g.record_arrival("fix04-stale-before-write");
                    g.enter_and_wait("fix04-stale-release");
                    MockReply::ToolCalls(vec![(
                        "w-stale-write".into(),
                        "write_file".into(),
                        json!({
                            "path": "note.md",
                            "content": "corrupted\n"
                        }),
                    )])
                }
                _ => {
                    if req
                        .last_tool_result
                        .as_deref()
                        .is_some_and(|res| res.contains("STALE_REVISION"))
                    {
                        stale_seen_c.store(true, Ordering::SeqCst);
                    }
                    MockReply::Text("旧回合写入被拒。".into())
                }
            }
        }),
    );
    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let ws = AgentWorkspace {
        project_id: "proj-stale".into(),
        root: proj,
    };
    let ctx_gen = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_951,
            "CREATE_STALE_WORKER",
            Some(&router_id),
            ctx_gen,
            Some(ws),
        )
        .unwrap();
    gate.wait_for_key("fix04-stale-before-write", Duration::from_secs(15));
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    let worker_id = works[0].work_id.clone();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let before_version = engine.current_task_version(&worker_id).unwrap_or(1);
    assert_eq!(
        lock(&handle.inner.state.worker_task_versions)
            .get(&worker_id)
            .copied(),
        Some(before_version),
        "running turn must be bound to the worker's current version"
    );

    // Simulate a concurrent revision advancing the same durable ledger and
    // live version map while the old turn is still in flight.
    let next_version = engine
        .register_work_correction(
            &worker_id,
            "fix04-stale-correction",
            "并发修订到新版本",
            None,
            "fix04-stale-fingerprint",
            now_ms(),
        )
        .expect("register concurrent revision");
    assert!(next_version > before_version);
    lock(&handle.inner.state.worker_task_versions)
        .insert(worker_id, next_version);
    gate.release("fix04-stale-release");
    wait_until(
        Duration::from_secs(15),
        || !handle.has_busy_session(),
        "old worker turn settles after stale write is denied",
    );
    assert!(
        stale_seen.load(Ordering::SeqCst),
        "old turn's mutating write_file MUST be denied with STALE_REVISION"
    );
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "before\n",
        "stale turn must not modify disk"
    );
    assert_eq!(handle.child_works(&router_id).len(), 1);
}

#[test]
fn fix04_stale_receipt_claim_is_superseded() {
    let root = temp_dir("fix04-stale-receipt");
    let proj = root.join("project_receipt");
    std::fs::create_dir_all(&proj).unwrap();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|req, _| {
            if is_router_req(req) {
                if req.last_user == "CREATE_RECEIPT_WORKER"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-receipt-create".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "版本回执测试",
                            "brief": "STEP_RECEIPT_BASE: 第一版任务",
                            "mode": "read_write",
                            "request_id": "fix04-receipt-base"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            MockReply::Text("done".into())
        }),
    );
    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let ws = AgentWorkspace {
        project_id: "proj-receipt".into(),
        root: proj,
    };
    let ctx_gen = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            40_971,
            "CREATE_RECEIPT_WORKER",
            Some(&router_id),
            ctx_gen,
            Some(ws),
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 1
        },
        "base worker settles",
    );
    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    handle
        .revise_work(
            &router_id,
            &worker_id,
            "STEP_RECEIPT_V2: 第二版任务",
            "fix04-receipt-v2",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || !handle.has_busy_session(),
        "revised worker settles",
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let current_version =
        engine.current_task_version(&worker_id).unwrap_or_default();
    assert!(
        current_version >= 2,
        "revise_work must advance the worker's authoritative task version, got v{current_version}"
    );

    // A real queued receipt still claiming the old v1 task version must be
    // rejected at admission after v2 became authoritative.
    let queue = flowy_agent_core::AcceptanceQueue::new(root.0.clone());
    let receipt = queue
        .accept_strict(
            &worker_id,
            "stale v1 retry",
            Some("fix04-stale-receipt"),
            now_ms(),
        )
        .unwrap();
    let attempt = "fix04-stale-attempt".to_owned();
    assert!(
        queue
            .take(&receipt.id, &attempt, now_ms(), 60_000)
            .unwrap()
            .is_some()
    );
    let claim = crate::handle::AcceptedClaim {
        receipt_id: receipt.id,
        attempt_id: attempt,
        session_id: worker_id.clone(),
        submission_id: "submission-stale-v1".into(),
        attempts: 1,
        expected_task_version: Some(1),
        expected_deliverables: Vec::new(),
        expected_write_paths: Vec::new(),
        dependency_context: None,
        attribution: flowy_agent_core::SubmissionAttribution::default(),
        structured_submission: None,
        heartbeat_cancel: flowy_agent_core::types::CancelToken::new(),
    };
    assert_eq!(
        handle.inner.submit_message_targeted(
            Some(&worker_id),
            "stale v1 retry",
            Some(40_990),
            Some(claim),
            None,
            None,
        ),
        Err(crate::handle::RECEIPT_SUPERSEDED_ERR)
    );
}
