use std::io::Read;
use std::sync::{Arc, Mutex};

use crate::office_write::tests::{
    hook as scripted_hook, path_exists, scratch, verify_generated,
};
use flowy_agent_core::{ContentBlock, ToolExecutionResult};
use serde_json::json;

use super::execute;

fn sample() -> serde_json::Value {
    json!({
        "path": "brief.docx",
        "title": "Q3 经营简报",
        "blocks": [
            {"type": "heading", "level": 1, "text": "收入"},
            {"type": "heading", "level": 2, "text": "East"},
            {"type": "heading", "level": 3, "text": "Detail"},
            {
                "type": "paragraph",
                "bookmark": "intro",
                "runs": [
                    {"text": "本季度收入为"},
                    {"text": "120万元", "bold": true},
                    {"text": "，同比增长15%。"}
                ]
            },
            {
                "type": "list",
                "ordered": false,
                "items": ["", "expand market", {"text": "keep margin", "bold": true}]
            },
            {
                "type": "list",
                "ordered": true,
                "items": ["第一步", "第二步"]
            },
            {
                "type": "table",
                "bookmark": "totals",
                "headers": ["Region", "Amount"],
                "rows": [["East", "10"], ["West"]]
            },
            {"type": "page_break"},
            {"type": "heading", "level": 2, "text": "Next"}
        ]
    })
}

#[test]
fn paragraph_bold_and_automatic_bookmarks_round_trip() {
    let root = scratch("docx-paragraph-bold");
    let cwd = root.display().to_string();
    let args = json!({"path":"report.docx", "title":"季度经营报告", "blocks":[
        {"type":"paragraph", "text":"普通说明", "bold":false},
        {"type":"paragraph", "text":"重点内容", "bold":true},
        {"type":"paragraph", "text":"默认正文"}
    ]});
    let result = execute(true, args, Some(&cwd), Some(&root), None);
    let ToolExecutionResult::Success { content, .. } = result else {
        panic!("{result:?}");
    };
    let xml = document_xml(&std::fs::read(root.join("report.docx")).unwrap());
    for (text, bold) in
        [("普通说明", false), ("重点内容", true), ("默认正文", false)]
    {
        let before = xml.split_once(text).unwrap().0;
        let run = before.rsplit_once("<w:r>").unwrap().1;
        assert_eq!(
            run.contains("<w:b ") || run.contains("<w:b/>"),
            bold,
            "{run}"
        );
    }
    let visible: serde_json::Value =
        serde_json::from_str(content[0].as_text().unwrap()).unwrap();
    let anchors = visible["anchors"].as_array().unwrap();
    assert_eq!(anchors.len(), 4);
    assert_eq!(verify_generated("report.docx", &root, anchors)["ok"], true);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_blocks_report_the_index_and_how_to_correct_bookmarks() {
    let err = |block| {
        let args = json!({"path":"brief.docx", "title":"Report", "blocks":[{"type":"page_break"},block]});
        super::schema::parse(args).unwrap_err()
    };
    let bad = err(
        json!({"type":"paragraph", "text":"note", "bold":false, "bookmark":"cover-note"}),
    );
    assert!(
        bad.contains("blocks[1].bookmark")
            && bad.contains("cover_note")
            && bad.contains("omit"),
        "{bad}"
    );
    let mixed =
        err(json!({"type":"paragraph", "runs":[{"text":"note"}], "bold":true}));
    assert!(
        mixed.contains("blocks[1]") && mixed.contains("runs[].bold"),
        "{mixed}"
    );
    let unknown =
        err(json!({"type":"heading", "level":1, "text":"x", "bold":false}));
    assert!(
        unknown.contains("blocks[1]") && unknown.contains("unknown field"),
        "{unknown}"
    );
    let properties =
        &super::parameters()["properties"]["blocks"]["items"]["properties"];
    assert_eq!(
        properties["bookmark"]["pattern"],
        "^[A-Za-z][A-Za-z0-9_]{0,39}$"
    );
}

#[test]
fn a_structured_document_round_trips_through_verify() {
    let root = scratch("docx-roundtrip");
    let cwd = root.display().to_string();
    let outcome = execute(true, sample(), Some(&cwd), Some(&root), None);
    let ToolExecutionResult::Success { value, content, .. } = outcome else {
        panic!("create_docx failed");
    };
    assert_eq!(value["status"], "ready");
    assert!(value["blocks"].as_u64().unwrap_or(0) >= 8);
    let path = root.join("brief.docx");
    let bytes = std::fs::read(&path).expect("docx bytes");
    assert_eq!(&bytes[..2], b"PK");
    let xml = document_xml(&bytes);
    assert!(
        xml.contains("w:name=\"doc_title\""),
        "title bookmark missing"
    );
    assert!(
        xml.contains("w:name=\"intro\""),
        "paragraph bookmark missing"
    );
    assert!(xml.contains("w:name=\"totals\""), "table bookmark missing");
    assert!(
        !xml.contains("w:name=\"_"),
        "bookmark names must not start with an underscore"
    );
    for level in 0..=2 {
        assert!(xml.contains(&format!("w:outlineLvl w:val=\"{level}\"")));
    }
    for section in xml.split("<w:bookmarkStart ").skip(1) {
        let (range, _) =
            section.split_once("<w:bookmarkEnd").expect("bookmark end");
        assert!(range.contains("</w:t>"), "empty bookmark range: {range}");
    }
    let preview =
        crate::office_read::parse_office_preview_bytes("docx", &bytes)
            .expect("undoc preview");
    let crate::office_read::OfficePreviewDocument::Docx { markdown, .. } =
        preview
    else {
        panic!("expected a docx preview");
    };
    assert!(
        markdown.contains("120"),
        "preview lost the amount: {markdown}"
    );
    assert!(
        markdown.contains("expand market"),
        "preview lost the list: {markdown}"
    );
    assert!(
        markdown.contains("Region"),
        "preview lost the table: {markdown}"
    );

    let [ContentBlock::Text { text }] = content.as_slice() else {
        panic!("missing model-visible tool result");
    };
    let visible: serde_json::Value =
        serde_json::from_str(text).expect("model-visible JSON");
    let anchors = visible["anchors"].as_array().expect("anchors");
    assert!(
        anchors.iter().any(|anchor| anchor["anchor"] == "totals"
            && anchor["value"] == "Region"),
        "table bookmark must be the first non-empty cell, got {anchors:?}"
    );
    assert!(
        anchors
            .iter()
            .any(|anchor| anchor["value"] == "expand market"),
        "list bookmark must be the first non-empty item, got {anchors:?}"
    );
    let verified = verify_generated("brief.docx", &root, anchors);
    assert_eq!(verified["ok"], true, "got {verified}");
    assert_eq!(verified["next_action"], "publish", "got {verified}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bookmark_sampling_preserves_content_and_reserves_explicit_names() {
    let mut blocks = vec![
        json!({"type":"paragraph", "text":"auto"});
        super::schema::MAX_BLOCKS - 1
    ];
    blocks.push(json!({"type":"paragraph", "text":"last", "bookmark":"B1"}));
    let (_, document) = super::schema::parse(json!({
        "path":"long.docx", "title":"Long", "blocks":blocks,
    }))
    .expect("parse");
    let rendered = super::render::render(&document).expect("long document");
    assert_eq!(rendered.anchors.len(), super::schema::MAX_ANCHORS);
    assert!(
        rendered
            .anchors
            .iter()
            .any(|anchor| anchor.name == "B1" && anchor.text == "last")
    );
    let xml = document_xml(&rendered.bytes);
    assert_eq!(
        xml.matches("<w:bookmarkStart ").count(),
        super::schema::MAX_BLOCKS + 1
    );
    assert!(!xml.contains("w:name=\"b1\""));
}

#[test]
fn rejected_documents_do_not_open_a_write_or_leave_a_file() {
    let root = scratch("docx-reject");
    let cwd = root.display().to_string();
    let events = Arc::new(Mutex::new(Vec::new()));
    let hook = scripted_hook(Arc::clone(&events), None);
    let mut args = sample();
    args["blocks"][3]["bookmark"] = json!("intro");
    args["blocks"][6]["bookmark"] = json!("intro");
    let outcome = execute(true, args, Some(&cwd), Some(&root), Some(&hook));
    assert!(
        matches!(outcome, ToolExecutionResult::Error { .. }),
        "duplicate bookmark must fail"
    );
    assert!(
        events.lock().expect("events").is_empty(),
        "validation must not begin a write"
    );
    assert!(!path_exists(&root.join("brief.docx")));

    let escaped = execute(
        true,
        json!({"path": "../outside.docx", "title": "T", "blocks": []}),
        Some(&cwd),
        Some(&root),
        Some(&hook),
    );
    assert!(matches!(escaped, ToolExecutionResult::Error { .. }));
    assert!(events.lock().expect("events").is_empty());

    let page = execute(
        true,
        json!({
            "path": "page.docx",
            "title": "T",
            "blocks": [{"type": "page_break", "bookmark": "nope"}]
        }),
        Some(&cwd),
        Some(&root),
        Some(&hook),
    );
    assert!(matches!(page, ToolExecutionResult::Error { .. }));
    assert!(!path_exists(&root.join("page.docx")));

    let blank = execute(
        true,
        json!({
            "path": "blank.docx",
            "title": "T",
            "blocks": [{"type": "paragraph", "text": "  ", "bookmark": "empty"}]
        }),
        Some(&cwd),
        Some(&root),
        Some(&hook),
    );
    assert!(matches!(blank, ToolExecutionResult::Error { .. }));
    assert!(!path_exists(&root.join("blank.docx")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_missing_generator_writes_nothing() {
    let root = scratch("docx-missing");
    let cwd = root.display().to_string();
    let outcome = execute(false, sample(), Some(&cwd), Some(&root), None);
    let ToolExecutionResult::Success { value, .. } = outcome else {
        panic!("missing must not be a tool error");
    };
    assert_eq!(value["status"], "missing");
    assert!(!path_exists(&root.join("brief.docx")));
    let _ = std::fs::remove_dir_all(&root);
}

fn document_xml(bytes: &[u8]) -> String {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut file = archive.by_name("word/document.xml").expect("document.xml");
    let mut xml = String::new();
    file.read_to_string(&mut xml).expect("xml");
    xml
}
