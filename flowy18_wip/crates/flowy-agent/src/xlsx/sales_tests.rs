use crate::office_write::tests::{hook, scratch, verify_generated};
use flowy_agent_core::{
    ToolCallArgs, ToolExecutionResult, ToolRunContext, tools::ToolRegistry,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn sales() -> Value {
    json!({"path":"sales.xlsx","sheets":[
        {"name":"明细","columns":[{"header":"商品","format":"text"},{"header":"数量","format":"integer"},{"header":"单价","format":"number"},{"header":"金额","format":"currency"}],
         "rows":[["美式",2,12,{"formula":"=B2*C2"}],["拿铁",1,18,{"formula":"=B3*C3"}],["美式",3,12,{"formula":"=B4*C4"}]]},
        {"name":"汇总","columns":[{"header":"商品","format":"text"},{"header":"金额","format":"number"}],
         "rows":[["美式",{"formula":"=SUM(明细!D2:D4)"}],["笔数",{"formula":"=COUNTIF(明细!A2:A4,A2)"}],
         ["合计",{"formula":"=SUMIF('明细'!$A$2:$A$4,\"美式\",明细!D2:D4)"}],
         ["非空",{"formula":"=COUNTA(明细!A2:A4)"}],["最高",{"formula":"=LARGE(明细!D2:D4,1)"}]]}
    ]})
}
fn success(result: ToolExecutionResult) -> Value {
    let ToolExecutionResult::Success { value, .. } = result else {
        panic!("{result:?}")
    };
    value
}

#[test]
fn sales_copy_recalculates_and_verifies_without_touching_source() {
    let root = scratch("sales-copy");
    let registry = ToolRegistry::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let guard = hook(Arc::clone(&events), None);
    registry
        .register(super::definition_with_guarded_write(Some(guard.clone())));
    crate::office_edit::register_editors(&registry, Some(guard));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let run = |name: &str, arguments: Value| {
        let tool = registry.get(name).unwrap();
        rt.block_on((tool.execute)(
            ToolCallArgs {
                call_id: "test".into(),
                name: name.into(),
                arguments,
            },
            ToolRunContext {
                project_session_id: None,
                signal: flowy_agent_core::CancelToken::new(),
                agent_id: None,
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: flowy_agent_core::SessionOrigin::Home,
                output_root: Some(root.clone()),
                artifact_delivery_available: true,
            },
        ))
    };
    let mut request = sales();
    request["validate_only"] = json!(true);
    assert_eq!(success(run("create_xlsx", request))["status"], "validated");
    assert!(events.lock().unwrap().is_empty());
    assert!(!crate::office_write::tests::path_exists(
        &root.join("sales.xlsx")
    ));
    let created = success(run("create_xlsx", sales()));
    let original = std::fs::read(root.join("sales.xlsx")).unwrap();
    let report = verify_generated(
        "sales.xlsx",
        &root,
        created["anchors"].as_array().unwrap(),
    );
    assert_eq!(report["ok"], true, "{report}");
    let inspect = |path: &str| {
        success(run("inspect_office", json!({"path":path,"sheet":"汇总"})))
    };
    let check = |book: &Value, values: [f64; 5]| {
        assert_eq!(book["editable"], true, "{book}");
        for (i, n) in values.into_iter().enumerate() {
            let addr = format!("B{}", i + 2);
            let cell = book["cells"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["sheet"] == "汇总" && c["cell"] == addr)
                .unwrap();
            assert_eq!(cell["value"]["cached"], n, "{cell}");
        }
    };
    let source = inspect("sales.xlsx");
    check(&source, [78., 2., 60., 3., 36.]);
    let mut edit = json!({"source_path":"sales.xlsx","path":"copy.xlsx","revision":source["revision"],
        "operations":[{"type":"set_cell","sheet":"明细","cell":"B4","value":4}],"validate_only":true});
    let mut stale = edit.clone();
    stale["revision"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert_eq!(
        success(run("edit_xlsx", stale))["issues"][0]["code"],
        "REVISION_CONFLICT"
    );
    assert_eq!(
        success(run("edit_xlsx", edit.clone()))["status"],
        "validated"
    );
    assert_eq!(events.lock().unwrap().len(), 2);
    assert!(!crate::office_write::tests::path_exists(
        &root.join("copy.xlsx")
    ));
    edit["validate_only"] = json!(false);
    let copied = success(run("edit_xlsx", edit.clone()));
    let after = inspect("copy.xlsx");
    check(&after, [90., 2., 72., 3., 48.]);
    assert_eq!(copied["revision_after"], after["revision"]);
    assert_eq!(std::fs::read(root.join("sales.xlsx")).unwrap(), original);
    assert!(
        matches!(run("edit_xlsx",edit),ToolExecutionResult::Error{code,..} if code=="DESTINATION_EXISTS")
    );
    let anchors = copied["anchors"].as_array().unwrap();
    assert!(anchors.contains(&json!({"anchor":"汇总!B4","value":"72"})));
    assert!(anchors.contains(&json!({"anchor":"明细!B4","value":"4"})));
    let report = verify_generated("copy.xlsx", &root, anchors);
    assert_eq!(report["ok"], true, "{report}");
    let failure = hook(Arc::clone(&events), Some("wal".into()));
    crate::office_edit::register_editors(&registry, Some(failure));
    let write = json!({"source_path":"sales.xlsx","path":"pending.xlsx","revision":source["revision"],
        "operations":[{"type":"set_cell","sheet":"明细","cell":"B4","value":5}]});
    let ToolExecutionResult::Error { code, message, .. } =
        run("edit_xlsx", write)
    else {
        panic!("expected WAL failure")
    };
    assert_eq!(code, "COMMIT_FAILED");
    let detail: Value = serde_json::from_str(&message).unwrap();
    assert_eq!(detail["side_effect"], "created");
    assert_eq!(detail["next_action"], "reconcile_output");
    assert!(crate::office_write::tests::path_exists(
        &root.join("pending.xlsx")
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn preflight_reports_multiple_issues_without_writing() {
    let root = scratch("sales-errors");
    let mut args = sales();
    let rows = &mut args["sheets"][1]["rows"];
    let formulas = [
        "=UNKNOWN(A2)",
        "=TODAY()",
        "=INDIRECT(A2)",
        "=RAND()",
        "=NOW()",
    ];
    for (i, expr) in formulas.iter().enumerate() {
        rows[i][1] = json!({"formula":expr});
    }
    args["validate_only"] = json!(true);
    let call = |v| super::execute(true, v, root.to_str(), Some(&root), None);
    let result = success(call(args.clone()));
    assert_eq!(result["issues"].as_array().unwrap().len(), 5);
    assert_eq!(result["issues"][1]["function"], "TODAY");
    args["validate_only"] = json!(false);
    let ToolExecutionResult::Error { code, content, .. } = call(args) else {
        panic!("expected refusal")
    };
    assert_eq!(code, "UNSUPPORTED_FORMULA");
    assert!(content[0].as_text().unwrap().contains("TODAY"));
    assert!(!crate::office_write::tests::path_exists(
        &root.join("sales.xlsx")
    ));
    let _ = std::fs::remove_dir_all(root);
}
