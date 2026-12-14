use std::io::Read;
use std::sync::{Arc, Mutex};

use crate::office_write::tests::{
    hook as scripted_hook, path_exists, scratch, verify_generated,
};
use flowy_agent_core::ToolExecutionResult;
use serde_json::json;

use super::execute;
use super::schema::excel_serial;

fn sample() -> serde_json::Value {
    json!({
        "path": "books.xlsx",
        "sheets": [
            {
                "name": "Sales",
                "freeze_rows": 1,
                "columns": [
                    {"header": "Item", "format": "text"},
                    {"header": "Qty", "format": "integer"},
                    {"header": "Price", "format": "currency"},
                    {"header": "Amount", "format": "currency"},
                    {"header": "Rate", "format": "percent"},
                    {"header": "When", "format": "date"},
                    {"header": "Active", "format": "text"}
                ],
                "rows": [
                    ["00123", 2, 10.5, {"formula": "=B2*C2"}, 0.15, {"date": "2024-01-01"}, true],
                    ["A-002", 1, 3, {"formula": "=B3*C3"}, null, {"date": "2026-12-14"}, false],
                    ["note", null, null, {"formula": "=1/3*3"}, null, null, "looks like =B2*C2"]
                ]
            },
            {
                "name": "Data",
                "columns": [
                    {"header": "Name", "format": "text"},
                    {"header": "Value", "format": "number"}
                ],
                "rows": [
                    ["gift", 0],
                    ["refund", -12.5],
                    ["alpha", 10],
                    ["beta", 0.5]
                ],
                "total_row": ["sum", {"formula": "=SUM(B2:B5)"}]
            },
            {
                "name": "Summary",
                "freeze_rows": 0,
                "auto_filter": false,
                "columns": [
                    {"header": "Label", "format": "text"},
                    {"header": "Total", "format": "number"}
                ],
                "rows": [
                    ["cross", {"formula": "=SUM(Data!B2:B5)"}],
                    ["precise", {"formula": "=0.00001*100000"}]
                ]
            }
        ]
    })
}

#[test]
fn excel_dates_use_the_1900_serial_system() {
    assert_eq!(excel_serial("1900-01-01").expect("epoch"), 1.0);
    assert_eq!(excel_serial("2024-01-01").expect("sample"), 45_292.0);
    assert_eq!(excel_serial("2026-12-14").expect("today"), 46_370.0);
    assert!(excel_serial("1900-02-29").is_err());
    assert!(excel_serial("2024-13-01").is_err());
    assert!(excel_serial("2024-1-01").is_err());
    assert!(excel_serial("2023-02-29").is_err());
    assert_eq!(excel_serial("1900-03-01").expect("after leap bug"), 61.0);
}

#[test]
fn a_workbook_round_trips_formulas_dates_and_verify() {
    let root = scratch("xlsx-roundtrip");
    let cwd = root.display().to_string();
    let outcome = execute(true, sample(), Some(&cwd), Some(&root), None);
    let ToolExecutionResult::Success { value, content, .. } = outcome else {
        panic!("create_xlsx failed: {outcome:?}");
    };
    assert_eq!(value["status"], "ready");
    assert_eq!(
        value["ranges"],
        json!([
            {"sheet": "Sales", "range": "A1:G4"},
            {"sheet": "Data", "range": "A1:B6"},
            {"sheet": "Summary", "range": "A1:B3"}
        ])
    );
    let visible: serde_json::Value =
        serde_json::from_str(content[0].as_text().expect("model text"))
            .expect("model-visible JSON");
    assert_eq!(visible["path"], value["path"]);
    let anchors = visible["anchors"].as_array().expect("anchors");
    let anchor = |name: &str| {
        anchors.iter().find_map(|item| {
            (item["anchor"] == name)
                .then(|| item["value"].as_str().unwrap_or("").to_owned())
        })
    };
    assert_eq!(anchor("Sales!A2").as_deref(), Some("00123"));
    assert_eq!(anchor("Sales!D2").as_deref(), Some("21"));
    assert_eq!(anchor("Sales!D4").as_deref(), Some("1"));
    assert_eq!(anchor("Sales!E2").as_deref(), Some("0.15"));
    assert_eq!(anchor("Sales!F2").as_deref(), Some("45292"));
    assert_eq!(anchor("Sales!G2").as_deref(), Some("1"));
    assert_eq!(anchor("Summary!B2").as_deref(), Some("-2"));
    assert_eq!(anchor("Summary!B3").as_deref(), Some("1"));
    assert_eq!(anchor("Data!B6").as_deref(), Some("-2"));

    let bytes = std::fs::read(root.join("books.xlsx")).expect("bytes");
    let xml = workbook_xml(&bytes);
    assert_eq!(
        xml.matches("<f").count(),
        6,
        "text that looks like a formula must stay text"
    );
    assert!(
        xml.contains(r#"<autoFilter ref="A1:G4"/>"#),
        "sales filter should cover the header and data rows"
    );
    assert!(
        xml.contains(r#"<autoFilter ref="A1:B5"/>"#),
        "total_row must stay outside the autofilter, xml={xml}"
    );
    assert!(
        !xml.contains(r#"<autoFilter ref="A1:B6"/>"#),
        "total_row must stay outside the autofilter, xml={xml}"
    );
    let preview =
        crate::office_read::parse_office_preview_bytes("xlsx", &bytes)
            .expect("preview");
    let crate::office_read::OfficePreviewDocument::Xlsx { sheets, .. } =
        preview
    else {
        panic!("expected an xlsx preview");
    };
    let rendered = format!("{sheets:?}");
    assert!(rendered.contains("00123"), "preview lost the order id");

    let verified = verify_generated("books.xlsx", &root, anchors);
    assert_eq!(verified["ok"], true, "got {verified}");
    assert_eq!(verified["next_action"], "publish", "got {verified}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repeated_or_missing_first_column_uses_coordinates() {
    let root = scratch("xlsx-coordinates");
    let args = json!({"path":"books.xlsx","sheets":[{
        "name":"Data",
        "columns":[{"title":"Item"},{"title":"Qty","format":"integer"}],
        "rows":[["key",1],["key",2],[null,3]]
    }]});
    let ToolExecutionResult::Success { value, .. } =
        execute(true, args, None, Some(&root), None)
    else {
        panic!("coordinate workbook failed");
    };
    let anchors = value["anchors"].as_array().expect("coordinates");
    assert!(anchors.contains(&json!({"anchor":"Data!B4","value":"3"})));
    assert_eq!(verify_generated("books.xlsx", &root, anchors)["ok"], true);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sparse_rows_stay_sparse_and_anchor_limit_does_not_cap_formulas() {
    let args = json!({"path":"books.xlsx","sheets":[{
        "name":"Data",
        "columns":vec![json!({"header":"Qty","format":"integer"});super::schema::MAX_COLUMNS],
        "rows":vec![json!([{"formula":"=1+1"}]);super::schema::MAX_ANCHORS + 1]
    }]});
    let (_, book) = super::schema::parse(args).expect("sparse input");
    assert!(book.sheets[0].rows.iter().all(|row| row.len() == 1));
    let output = super::render::render(&book).expect("sampled formulas");
    assert_eq!(output.anchors.len(), super::schema::MAX_ANCHORS);
    assert_eq!(
        workbook_xml(&output.bytes).matches("<f>").count(),
        super::schema::MAX_ANCHORS + 1
    );
}

#[test]
fn unsafe_formulas_and_bad_inputs_leave_no_file() {
    let root = scratch("xlsx-reject");
    let cwd = root.display().to_string();
    let events = Arc::new(Mutex::new(Vec::new()));
    let hook = scripted_hook(Arc::clone(&events), None);
    let cases = [
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "number"}, {"header": "B", "format": "number"}],
                "rows": [[{"formula": "=B2"}, {"formula": "=A2"}]]
            }]
        }),
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "number"}],
                "rows": [[{"formula": "=[Book.xlsx]Sheet1!A1"}]]
            }]
        }),
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "number"}],
                "rows": [[{"formula": "=VLOOKUP(1,A1:A1,1,0)"}]]
            }]
        }),
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "bad:name",
                "columns": [{"header": "A", "format": "text"}],
                "rows": [["ok"]]
            }]
        }),
        json!({
            "path": "../outside.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "text"}],
                "rows": [["ok"]]
            }]
        }),
        json!({
            "path": "bad.xls",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "text"}],
                "rows": [["ok"]]
            }]
        }),
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "text"}],
                "rows": [["ok\u{0001}"]]
            }]
        }),
        json!({
            "path": "bad.xlsx",
            "sheets": [{
                "name": "Sheet1",
                "columns": [{"header": "A", "format": "number"}],
                "rows": [[1e16]]
            }]
        }),
    ];
    for arguments in cases {
        let outcome =
            execute(true, arguments, Some(&cwd), Some(&root), Some(&hook));
        assert!(
            matches!(outcome, ToolExecutionResult::Error { .. }),
            "expected rejection, got {outcome:?}"
        );
    }
    assert!(
        events.lock().expect("events").is_empty(),
        "rejected workbooks must not begin a write"
    );
    assert!(!path_exists(&root.join("bad.xlsx")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_missing_generator_writes_nothing() {
    let root = scratch("xlsx-missing");
    let cwd = root.display().to_string();
    let outcome = execute(false, sample(), Some(&cwd), Some(&root), None);
    let ToolExecutionResult::Success { value, .. } = outcome else {
        panic!("missing must not be a tool error");
    };
    assert_eq!(value["status"], "missing");
    assert!(!path_exists(&root.join("books.xlsx")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_wal_commit_keeps_the_new_file() {
    let root = scratch("xlsx-wal");
    let cwd = root.display().to_string();
    let events = Arc::new(Mutex::new(Vec::new()));
    let hook =
        scripted_hook(Arc::clone(&events), Some("disk journal".to_owned()));
    let outcome = execute(true, sample(), Some(&cwd), Some(&root), Some(&hook));
    let ToolExecutionResult::Error { code, .. } = outcome else {
        panic!("commit failure must be an error");
    };
    assert_eq!(code, "WAL_COMMIT_FAILED");
    assert!(path_exists(&root.join("books.xlsx")));
    assert_eq!(
        events.lock().expect("events").as_slice(),
        ["begin", "commit"]
    );
    let _ = std::fs::remove_dir_all(&root);
}

fn workbook_xml(bytes: &[u8]) -> String {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut xml = String::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("entry");
        let name = file.name().replace('\\', "/");
        if name.contains("worksheets/sheet") {
            file.read_to_string(&mut xml).expect("sheet xml");
        }
    }
    xml
}
