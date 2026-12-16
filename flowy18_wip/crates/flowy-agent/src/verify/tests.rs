use super::contract::*;
use super::ooxml::*;
use super::provenance::evaluate_provenance;
use super::*;
use std::io::Write;
use zip::write::SimpleFileOptions;

fn anchor(name: &str, value: &str) -> DeckAnchor {
    DeckAnchor {
        anchor: name.to_owned(),
        value: value.to_owned(),
    }
}

fn pair(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

fn write_zip(path: &Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    for (name, body) in entries {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(body.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

fn tool_context(root: &Path) -> ToolRunContext {
    ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::CancelToken::new(),
        agent_id: Some("s-verify".to_owned()),
        cwd: Some(root.display().to_string()),
        todos: None,
        submission_id: Some("sub-verify".to_owned()),
        session_origin: flowy_agent_core::SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: true,
    }
}

#[test]
fn every_code_is_reported_distinctly() {
    let deck = vec![
        pair("S0-title", "T"),
        pair("S0-title", "T"),
        pair("S0-extra", "x"),
    ];
    let expected = vec![
        anchor("S0-title", "T"),
        anchor("S0-body", "one"),
        anchor("S0-value", "wrong"),
    ];
    let report = evaluate("deck.pptx", 2, 1, &deck, &expected);
    assert!(!report.ok);
    let codes: Vec<&str> =
        report.issues.iter().map(|issue| issue.code).collect();
    assert!(codes.contains(&STRUCTURE));
    assert!(codes.contains(&ANCHOR_DUPLICATE));
    assert!(codes.contains(&ANCHOR_MISSING));
    assert!(codes.contains(&ANCHOR_INVALID));
}

#[test]
fn brief_contract_extracts_counts_and_skips_ordinals() {
    let east = BriefContract::from_brief("请做一份3页华东区汇报 q3-east.pptx");
    assert_eq!(east.min_slides, Some(3));
    assert_eq!(east.expected_filenames, vec!["q3-east.pptx"]);

    assert_eq!(
        BriefContract::from_brief("制作两页总结").min_slides,
        Some(2)
    );
    assert_eq!(
        BriefContract::from_brief("Create a 4-slide review").min_slides,
        Some(4)
    );
    assert_eq!(
        BriefContract::from_brief("把第3页标题改成Q4").min_slides,
        None
    );
}

#[test]
fn inventory_filenames_are_not_deliverables_and_exclusive_write_is_exact() {
    let inventory = extract_explicit_filenames(
        "2. 现有技术栈与版本：package.json / go.mod / pom.xml / requirements.txt / Cargo.toml / *.csproj",
    );
    assert!(
        inventory.is_empty(),
        "a slash-separated inventory is not a deliverable: {inventory:?}"
    );

    let survey = "先摸清现状，并把结果写入文件 docs/rust-refactor/00-current-state.md。\n\
        2. 现有技术栈与版本：package.json / go.mod / requirements.txt / Cargo.toml\n\
        唯一允许的写入是创建 docs/rust-refactor/00-current-state.md。";
    assert_eq!(
        extract_explicit_filenames(survey),
        vec!["00-current-state.md".to_owned()]
    );

    let exclusive = extract_explicit_filenames(
        "写入 draft.md。唯一允许的写入是创建 final.md。",
    );
    assert_eq!(exclusive, vec!["final.md".to_owned()]);
}

#[tokio::test]
async fn shrinking_deck_below_brief_min_slides_fails_even_when_worker_lowers_declared_slides()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-anticheat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let deck = root.join("q3-east.pptx");
    crate::pptx::write_deck(
        &deck,
        "华东区Q3汇报",
        &["上海6.1亿".to_owned(), "江苏4.2亿".to_owned()],
    )
    .unwrap();
    let store = DeliveryStore::new(root.join("delivery"));
    let contract = BriefContract::from_brief(
        "请生成一份3页华东区汇报 q3-east.pptx 并核验后交付",
    );
    let tool = definition_with_semantic_and_contract(
        Some(store.clone()),
        None,
        Some(contract),
    );
    let args = ToolCallArgs {
        call_id: "call-cheat".to_owned(),
        name: "verify_deck".to_owned(),
        arguments: json!({
            "path": "q3-east.pptx",
            "slides": 2,
            "anchors": [
                {"anchor": "S0-title", "value": "华东区Q3汇报"},
                {"anchor": "S0-body", "value": "上海6.1亿"},
                {"anchor": "S1-title", "value": "华东区Q3汇报 · 2"},
                {"anchor": "S1-body", "value": "江苏4.2亿"},
            ],
        }),
    };
    let ToolExecutionResult::Success { value, .. } =
        (tool.execute)(args, tool_context(&root)).await
    else {
        panic!("failed verification must return a structured report");
    };
    assert_eq!(value["ok"], false);
    assert_eq!(value["next_action"], "clarify_or_rebuild");
    let issues = value["issues"].as_array().unwrap();
    assert!(issues.iter().any(|item| {
        item["code"] == STRUCTURE && item["field"] == "brief_min_slides"
    }));
    assert_eq!(
        store.check(&deck).unwrap(),
        Some(delivery::BlockReason::VerificationFailed)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn docx_and_xlsx_verifiers_pass_valid_ooxml_and_block_broken_archives() {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-ooxml-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = DeliveryStore::new(root.join("delivery"));

    let docx = root.join("memo.docx");
    write_zip(
        &docx,
        &[(
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:bookmarkStart w:id="0" w:name="summary"/><w:r><w:t>Q3 revenue &amp; growth</w:t></w:r></w:p></w:body></w:document>"#,
        )],
    );
    let xlsx = root.join("sales.xlsx");
    write_zip(
        &xlsx,
        &[
            ("xl/workbook.xml", "<workbook/>"),
            (
                "xl/sharedStrings.xml",
                "<sst><si><t>Region</t></si><si><t>Revenue</t></si><si><t>East</t></si></sst>",
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>6.1</v></c></row></sheetData></worksheet>"#,
            ),
        ],
    );
    let broken = root.join("broken.xlsx");
    std::fs::write(&broken, b"hello").unwrap();

    let tool = artifact_definition(Some(store.clone()), None);
    let docx_res = (tool.execute)(
            ToolCallArgs {
                call_id: "c-docx".to_owned(),
                name: "verify_artifact".to_owned(),
                arguments: json!({
                    "path": "memo.docx",
                    "anchors": [{"anchor": "summary", "value": "Q3 revenue & growth"}],
                }),
            },
            tool_context(&root),
        )
        .await;
    let ToolExecutionResult::Success { value: dv, .. } = docx_res else {
        panic!("docx verification failed");
    };
    assert_eq!(dv["ok"], true);
    assert_eq!(dv["anchor"], "bookmark");
    assert_eq!(store.check(&docx).unwrap(), None);

    let xlsx_res = (tool.execute)(
        ToolCallArgs {
            call_id: "c-xlsx".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({
                "path": "sales.xlsx",
                "anchors": [
                    {"anchor": "East:Revenue", "value": "6.1"},
                    {"anchor": "B2", "value": "6.1"},
                    {"anchor": "East", "value": "East | 6.1"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await;
    let ToolExecutionResult::Success { value: xv, .. } = xlsx_res else {
        panic!("xlsx verification failed");
    };
    assert_eq!(xv["ok"], true);
    assert_eq!(xv["anchor"], "row_key");
    assert_eq!(store.check(&xlsx).unwrap(), None);

    let broken_res = (tool.execute)(
        ToolCallArgs {
            call_id: "c-broken".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({ "path": "broken.xlsx" }),
        },
        tool_context(&root),
    )
    .await;
    let ToolExecutionResult::Success { value: bv, .. } = broken_res else {
        panic!("broken archive must return structured failed report");
    };
    assert_eq!(bv["ok"], false);
    assert_eq!(
        store.check(&broken).unwrap(),
        Some(delivery::BlockReason::VerificationFailed)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn followup_contract_inherits_slides_and_quote_while_updating_date() {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-followup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = DeliveryStore::new(root.join("delivery"));

    // Reference document count ("参考那份20页的旧报告") must not override target "3页".
    let rev1 = BriefContract::from_brief(
        "参考那份20页的旧报告，请做报价表＋3页汇报，报价 35 万，日期 2026-11-25",
    );
    assert_eq!(rev1.revision, 1);
    assert_eq!(rev1.min_slides, Some(3));
    assert_eq!(rev1.required_items.len(), 2);
    assert_eq!(
        rev1.pinned_facts.get("quote").map(String::as_str),
        Some("35万")
    );
    assert_eq!(
        rev1.pinned_facts.get("date").map(String::as_str),
        Some("2026-11-25")
    );

    // Turn 2 only edits the date: must keep min_slides=3, required_items=2, quote=35万.
    let rev2 = BriefContract::evolve(
        Some(&rev1.to_work_contract()),
        "只改一下日期为 2026-12-01",
    );
    assert_eq!(rev2.revision, 2);
    assert_eq!(rev2.min_slides, Some(3));
    assert_eq!(rev2.required_items.len(), 2);
    assert_eq!(
        rev2.pinned_facts.get("quote").map(String::as_str),
        Some("35万")
    );
    assert_eq!(
        rev2.pinned_facts.get("date").map(String::as_str),
        Some("2026-12-01")
    );

    let tool = definition_with_options(
        Some(store.clone()),
        None,
        Some(rev2.clone()),
        None,
    );

    // Wrong quote (38万 instead of inherited 35万) must fail VALUE_MISMATCH/brief_quote.
    let wrong_quote = root.join("wrong-quote.pptx");
    crate::pptx::write_deck(
        &wrong_quote,
        "项目汇报",
        &[
            "日期 2026-12-01".to_owned(),
            "报价 38万".to_owned(),
            "结论".to_owned(),
        ],
    )
    .unwrap();
    let ToolExecutionResult::Success { value: wq, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-wq".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "wrong-quote.pptx",
                "slides": 3,
                "anchors": [
                    {"anchor": "S0-title", "value": "项目汇报"},
                    {"anchor": "S0-body", "value": "日期 2026-12-01"},
                    {"anchor": "S1-title", "value": "项目汇报 · 2"},
                    {"anchor": "S1-body", "value": "报价 38万"},
                    {"anchor": "S2-title", "value": "项目汇报 · 3"},
                    {"anchor": "S2-body", "value": "结论"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured report");
    };
    assert_eq!(wq["ok"], false);
    assert_eq!(wq["contract_revision"], 2);
    assert!(wq["issues"].as_array().unwrap().iter().any(|i| {
        i["code"] == VALUE_MISMATCH && i["field"] == "brief_quote"
    }));

    // Correct 3 slides + inherited 35万 + updated 2026-12-01 passes and tags rev=2.
    let good = root.join("good-rev2.pptx");
    crate::pptx::write_deck(
        &good,
        "项目汇报",
        &[
            "日期 2026-12-01".to_owned(),
            "报价 35万".to_owned(),
            "结论".to_owned(),
        ],
    )
    .unwrap();
    let ToolExecutionResult::Success { value: ok_val, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-ok".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "good-rev2.pptx",
                "slides": 3,
                "anchors": [
                    {"anchor": "S0-title", "value": "项目汇报"},
                    {"anchor": "S0-body", "value": "日期 2026-12-01"},
                    {"anchor": "S1-title", "value": "项目汇报 · 2"},
                    {"anchor": "S1-body", "value": "报价 35万"},
                    {"anchor": "S2-title", "value": "项目汇报 · 3"},
                    {"anchor": "S2-body", "value": "结论"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured report");
    };
    assert_eq!(ok_val["ok"], true);
    assert_eq!(ok_val["contract_revision"], 2);
    assert_eq!(
        store
            .latest_report(&good)
            .unwrap()
            .unwrap()
            .contract_revision,
        Some(2)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn empty_anchors_blocked_and_multisheet_xlsx_isolates_headers_and_formulas()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-multisheet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = DeliveryStore::new(root.join("delivery"));

    let multi = root.join("quote.xlsx");
    write_zip(
        &multi,
        &[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Summary" sheetId="1"/><sheet name="Detail" sheetId="2"/></sheets></workbook>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Price</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Total</t></is></c><c r="B2"><f>SUM(Detail!B2:B3)</f></c></row></sheetData></worksheet>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>SKU</t></is></c><c r="B1" t="inlineStr"><is><t>Cost</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>A-1</t></is></c><c r="B2"><v>350000</v></c></row></sheetData></worksheet>"#,
            ),
        ],
    );

    let tool = artifact_definition(Some(store.clone()), None);
    // Empty anchors must be refused as STRUCTURE/anchors.
    let ToolExecutionResult::Success {
        value: empty_res, ..
    } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-empty".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({
                "path": "quote.xlsx",
                "anchors": [],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured failed report");
    };
    assert_eq!(empty_res["ok"], false);
    assert!(
        empty_res["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| { i["code"] == STRUCTURE && i["field"] == "anchors" })
    );

    // Sheet-qualified cells and isolated Sheet 2 headers match cleanly, while a
    // formula cell without cached `<v>` fails closed (`ok=false`, `unknown`).
    let ToolExecutionResult::Success {
        value: uncached_res,
        ..
    } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-multi-uncached".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({
                "path": "quote.xlsx",
                "anchors": [
                    {"anchor": "Summary!A1", "value": "Item"},
                    {"anchor": "Detail!A1", "value": "SKU"},
                    {"anchor": "Detail!A-1:Cost", "value": "350000"},
                    {"anchor": "Summary!B2", "value": "=SUM(Detail!B2:B3)"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured report");
    };
    assert_eq!(uncached_res["ok"], false, "got {uncached_res}");
    assert_ne!(uncached_res["next_action"], "publish", "got {uncached_res}");
    assert_eq!(
        uncached_res["four_state_verdict"], "unknown",
        "got {uncached_res}"
    );
    assert_eq!(
        uncached_res["four_state_allows_delivery"], false,
        "got {uncached_res}"
    );

    // When the cross-sheet formula carries its matching cached `<v>`, full
    // multi-sheet verification passes and unlocks `publish`.
    let cached = root.join("quote-cached.xlsx");
    write_zip(
        &cached,
        &[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Summary" sheetId="1"/><sheet name="Detail" sheetId="2"/></sheets></workbook>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Price</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Total</t></is></c><c r="B2"><f>SUM(Detail!B2:B3)</f><v>350000</v></c></row></sheetData></worksheet>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>SKU</t></is></c><c r="B1" t="inlineStr"><is><t>Cost</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>A-1</t></is></c><c r="B2"><v>350000</v></c></row></sheetData></worksheet>"#,
            ),
        ],
    );
    let ToolExecutionResult::Success { value: ok_res, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-multi-cached".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({
                "path": "quote-cached.xlsx",
                "anchors": [
                    {"anchor": "Summary!A1", "value": "Item"},
                    {"anchor": "Detail!A1", "value": "SKU"},
                    {"anchor": "Detail!A-1:Cost", "value": "350000"},
                    {"anchor": "Summary!B2", "value": "350000"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured report");
    };
    assert_eq!(ok_res["ok"], true, "got {ok_res}");
    assert_eq!(ok_res["next_action"], "publish", "got {ok_res}");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn second_value_mismatch_locks_rerender_once_to_clarify_or_rebuild() {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-rerender-cap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let deck = root.join("cap.pptx");
    crate::pptx::write_deck(&deck, "T", &["actual".to_owned()]).unwrap();
    let failures: VerifyFailureTracker = Arc::new(Mutex::new(HashMap::new()));
    let tool = definition_with_options(None, None, None, Some(failures));
    let call = || ToolCallArgs {
        call_id: "c-cap".to_owned(),
        name: "verify_deck".to_owned(),
        arguments: json!({
            "path": "cap.pptx",
            "slides": 1,
            "anchors": [
                {"anchor": "S0-title", "value": "T"},
                {"anchor": "S0-body", "value": "expected-different"},
            ],
        }),
    };
    let ToolExecutionResult::Success { value: first, .. } =
        (tool.execute)(call(), tool_context(&root)).await
    else {
        panic!("first report");
    };
    assert_eq!(first["ok"], false);
    assert_eq!(first["next_action"], "rerender_once");

    let ToolExecutionResult::Success { value: second, .. } =
        (tool.execute)(call(), tool_context(&root)).await
    else {
        panic!("second report");
    };
    assert_eq!(second["ok"], false);
    assert_eq!(
        second["next_action"], "clarify_or_rebuild",
        "second failure on same artifact in one turn must lock next_action"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn provenance_distinguishes_templates_samples_and_unconfirmed_facts() {
    let claim = |kind: &str| -> ProvenanceClaim {
        serde_json::from_value(json!({"field":"revenue","kind":kind})).unwrap()
    };
    let blank = evaluate_provenance(&[claim("template")], None);
    assert!(blank.issues.is_empty() && blank.warnings.is_empty());
    let sample = claim("sample_data");
    let examples = evaluate_provenance(&[sample.clone(), sample.clone()], None);
    assert_eq!(examples.warnings, ["sample_data"]);
    assert_eq!(provenance_warning_count(&examples.warnings), 0);
    let mixed = evaluate_provenance(
        &[sample, claim("model_recall"), claim("user_file")],
        None,
    );
    assert_eq!(provenance_warning_count(&mixed.warnings), 1);
    assert_eq!(mixed.issues[0].code, PROVENANCE_INVALID);
}

#[tokio::test]
async fn provenance_missing_and_model_recall_warn_without_blocking() {
    let root = std::env::temp_dir()
        .join(format!("flowy-prov-warn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let deck = root.join("deck.pptx");
    crate::pptx::write_deck(&deck, "T", &["body".to_owned()]).unwrap();
    let store = DeliveryStore::new(root.join("delivery"));
    let tool = definition(Some(store));

    let mut claims = vec![
        json!({"field":"example","kind":"sample_data"});
        provenance::MAX_PROVENANCE_CLAIMS
    ];
    claims.push(json!({"field":"revenue","kind":"user_file"}));
    let excess = (tool.execute)(
        ToolCallArgs {
            call_id: "prov-excess".into(),
            name: "verify_deck".into(),
            arguments: json!({"path":"deck.pptx","slides":1,"provenance":claims}),
        },
        tool_context(&root),
    ).await;
    assert!(
        matches!(excess, ToolExecutionResult::Error { code, .. } if code == "INVALID_ARGS")
    );

    // Omitting provenance warns but still passes.
    let ToolExecutionResult::Success { value: missing, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-prov-1".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "deck.pptx",
                "slides": 1,
                "anchors": [
                    {"anchor": "S0-title", "value": "T"},
                    {"anchor": "S0-body", "value": "body"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected report");
    };
    assert_eq!(missing["ok"], true);
    assert_eq!(
        missing["provenance_warnings"],
        json!(["provenance_missing"])
    );

    // Explicit model_recall warns with field tag and still passes.
    let ToolExecutionResult::Success { value: recall, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-prov-2".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "deck.pptx",
                "slides": 1,
                "anchors": [
                    {"anchor": "S0-title", "value": "T"},
                    {"anchor": "S0-body", "value": "body"},
                ],
                "provenance": [
                    {"field": "S0-body", "kind": "model_recall"}
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected report");
    };
    assert_eq!(recall["ok"], true);
    assert_eq!(
        recall["provenance_warnings"],
        json!(["model_recall:S0-body"])
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn provenance_user_file_validates_existence_confinement_and_sha256() {
    let root = std::env::temp_dir()
        .join(format!("flowy-prov-userfile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("ws");
    let outside = root.join("outside.txt");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(&outside, b"secret outside").unwrap();
    let src = ws.join("source.csv");
    std::fs::write(&src, b"region,sales\nEast,12.4\n").unwrap();
    let src_hash = delivery::hash_bytes(b"region,sales\nEast,12.4\n");

    let deck = ws.join("deck.pptx");
    crate::pptx::write_deck(&deck, "T", &["body".to_owned()]).unwrap();
    let store = DeliveryStore::new(root.join("delivery"));
    let tool = definition(Some(store.clone()));

    // 1) Valid user_file with matching SHA-256 passes cleanly with 0 warnings.
    let ToolExecutionResult::Success { value: ok_res, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-ok".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "deck.pptx",
                "slides": 1,
                "anchors": [
                    {"anchor": "S0-title", "value": "T"},
                    {"anchor": "S0-body", "value": "body"},
                ],
                "provenance": [
                    {"field": "S0-body", "kind": "user_file", "path": "source.csv", "sha256": src_hash}
                ],
            }),
        },
        tool_context(&ws),
    )
    .await
    else {
        panic!("expected report");
    };
    assert_eq!(ok_res["ok"], true, "got {ok_res}");
    assert_eq!(ok_res["provenance_warnings"], json!([]));

    // 2) Missing file, tampered SHA-256, and escaping path all hard-block.
    for (case, prov) in [
        (
            "missing",
            json!([{"field": "S0-body", "kind": "user_file", "path": "no-such.csv"}]),
        ),
        (
            "bad-sha",
            json!([{"field": "S0-body", "kind": "user_file", "path": "source.csv", "sha256": "0000deadbeef"}]),
        ),
        (
            "escape",
            json!([{"field": "S0-body", "kind": "user_file", "path": "../outside.txt"}]),
        ),
    ] {
        let ToolExecutionResult::Success { value: blocked, .. } = (tool
            .execute)(
            ToolCallArgs {
                call_id: format!("c-{case}"),
                name: "verify_deck".to_owned(),
                arguments: json!({
                    "path": "deck.pptx",
                    "slides": 1,
                    "anchors": [
                        {"anchor": "S0-title", "value": "T"},
                        {"anchor": "S0-body", "value": "body"},
                    ],
                    "provenance": prov,
                }),
            },
            tool_context(&ws),
        )
        .await
        else {
            panic!("expected blocked report for {case}");
        };
        assert_eq!(blocked["ok"], false, "case {case} must fail: {blocked}");
        assert_eq!(blocked["next_action"], "clarify_or_rebuild");
        assert!(
            blocked["issues"].as_array().unwrap().iter().any(|issue| {
                issue["code"] == PROVENANCE_INVALID
                    && issue["field"] == "S0-body"
            }),
            "case {case} must emit PROVENANCE_INVALID: {blocked}"
        );
    }

    // DeliveryStore must also block delivery because the latest persisted report failed.
    let delivery = store
        .deliver_with(&deck, false, 100, |_| Ok(()))
        .expect("deliver_with");
    assert!(!delivery.outcome.delivered);
    assert_eq!(
        delivery.outcome.blocked,
        Some(delivery::BlockReason::VerificationFailed)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn followup_contract_handles_quote_date_rename_input_sources_and_chinese_teens()
{
    // 1) Input source file "根据 source.csv 做 q3.pptx" must NOT require source.csv.
    let c1 = BriefContract::from_brief(
        "根据 source.csv 做一份 十五页 PPT 叫 q3.pptx，报价 35 万，日期 2026-11-25",
    );
    assert_eq!(c1.min_slides, Some(15));
    assert_eq!(c1.expected_filenames, vec!["q3.pptx"]);
    assert_eq!(
        c1.pinned_facts.get("quote").map(String::as_str),
        Some("35万")
    );
    assert_eq!(
        c1.pinned_facts.get("date").map(String::as_str),
        Some("2026-11-25")
    );

    // Ordinal "第十二页" must NOT be extracted as 2 slides or 12 slides.
    let ord = BriefContract::from_brief("修改第十二页标题即可");
    assert_eq!(ord.min_slides, None);

    // 2) Multi-turn quote & date updates + rename replace old values instead of
    //    keeping stale quote/date/filename.
    let w1 = c1.to_work_contract();
    let c2 = BriefContract::evolve(
        Some(&w1),
        "把报价改成 40 万，日期从 2026-11-25 改成 2026-12-01，并改名为 q4.pptx",
    );
    assert_eq!(c2.revision, 2);
    assert_eq!(c2.min_slides, Some(15));
    assert_eq!(c2.expected_filenames, vec!["q4.pptx"]);
    assert_eq!(
        c2.pinned_facts.get("quote").map(String::as_str),
        Some("40万")
    );
    assert_eq!(
        c2.pinned_facts.get("date").map(String::as_str),
        Some("2026-12-01")
    );

    // 3) Quote boundary matching must not false-match "135万" or "3500000" for "35万".
    let mut issues = Vec::new();
    c1.check_pinned_facts("报价 135万，日期 2026-11-25", &mut issues);
    assert!(
        issues.iter().any(|i| i.field == "brief_quote"),
        "35万 must not match 135万: {issues:?}"
    );
    let mut ok_issues = Vec::new();
    c1.check_pinned_facts("报价 35万，日期 2026-11-25", &mut ok_issues);
    assert!(ok_issues.is_empty(), "exact quote must pass: {ok_issues:?}");
}

#[test]
fn provenance_invalid_maps_to_dedicated_ui_key_and_fails_closed_without_cwd() {
    assert_eq!(ui_key(PROVENANCE_INVALID), "verify.provenance_invalid");
    let eval = evaluate_provenance(
        &[ProvenanceClaim {
            field: "S0-body".to_owned(),
            kind: super::provenance::ProvenanceKind::UserFile,
            path: Some("data.csv".to_owned()),
            sha256: None,
            note: None,
        }],
        None,
    );
    assert!(
        eval.issues.iter().any(|i| i.code == PROVENANCE_INVALID),
        "user_file provenance with cwd=None must fail closed: {eval:?}"
    );
}

#[test]
fn round2_contract_edge_cases_quotes_dates_renames_and_slide_reduction() {
    // 1. Thousand-separated quotes, trailing sentence period, and trailing non-currency numbers
    assert_eq!(
        extract_quote_fact("报价 350,000 元").as_deref(),
        Some("350000元")
    );
    assert_eq!(
        extract_quote_fact("Update price to 400000.").as_deref(),
        Some("400000")
    );
    assert_eq!(
        extract_quote_fact("报价 35 万（有效期至 2026-12-01）").as_deref(),
        Some("35万")
    );
    assert_eq!(
        extract_quote_fact("报价 35 万含 2 年维保，分 3 期付款").as_deref(),
        Some("35万")
    );
    // 2. `.00` currency and sentence-ending amounts match; `.5` still rejected
    assert!(quote_matches(&compact_text("总价 ¥350,000.00"), "35万"));
    assert!(quote_matches(
        &compact_text("Total price is 350000."),
        "35万"
    ));
    assert!(!quote_matches(&compact_text("总价 ¥350,000.50"), "35万"));
    // 3. Date boundary prevents `2026-12-01` from falsely matching `2026-12-15`
    assert!(!date_matches(
        &compact_text("日期 2026-12-15"),
        "2026-12-01"
    ));
    assert!(date_matches(
        &compact_text("Date: 2026-12-01."),
        "2026-12-01"
    ));
    // 4. Word-bounded input/output markers & targeted rename
    let spreadsheet =
        BriefContract::from_brief("Make a spreadsheet named q3.xlsx");
    assert_eq!(spreadsheet.expected_filenames, vec!["q3.xlsx".to_owned()]);
    let read_named =
        BriefContract::from_brief("读取名为 source.csv 的表格生成 q3.pptx");
    assert_eq!(read_named.expected_filenames, vec!["q3.pptx".to_owned()]);
    let rename_from = BriefContract::evolve(
        Some(&read_named.to_work_contract()),
        "把文件名从 q3.pptx 改成 q4.pptx",
    );
    assert_eq!(rename_from.expected_filenames, vec!["q4.pptx".to_owned()]);
    let multi = BriefContract::from_brief("生成 east.pptx 和 west.pptx");
    let renamed_one = BriefContract::evolve(
        Some(&multi.to_work_contract()),
        "把 west.pptx 改名为 west-v2.pptx",
    );
    assert_eq!(
        renamed_one.expected_filenames,
        vec!["east.pptx".to_owned(), "west-v2.pptx".to_owned()]
    );
    let paren_rename = BriefContract::evolve(
        Some(&read_named.to_work_contract()),
        "改名为 q4.pptx（原 q3.pptx）",
    );
    assert_eq!(paren_rename.expected_filenames, vec!["q4.pptx".to_owned()]);
    // 5. Slide-count reduction picks the target count
    let reduced = BriefContract::from_brief("把 5 页改成 3 页");
    assert_eq!(reduced.min_slides, Some(3));
}

#[test]
fn round4_laoyeye_adversarial_contract_and_pptx_preflight_cases() {
    // 1. Mixed Chinese + ASCII filename & pure Chinese filename
    let mixed = BriefContract::from_brief("帮我做一份季度汇报_2026.pptx");
    assert_eq!(
        mixed.expected_filenames,
        vec!["季度汇报_2026.pptx".to_owned()]
    );
    let cn_only =
        BriefContract::from_brief("打开 data.xlsx 看一下数据，写一份总结.pptx");
    assert_eq!(cn_only.expected_filenames, vec!["总结.pptx".to_owned()]);
    let uploaded = BriefContract::from_brief("我上传了 raw.csv，帮我做PPT");
    assert_eq!(uploaded.expected_filenames, Vec::<String>::new());

    // 2. Non-PPT "页" and upper bounds never fabricate phantom `.pptx` or inflate `min_slides`
    let word_doc =
        BriefContract::from_brief("帮我写一份5页的Word报告 report.docx");
    assert_eq!(word_doc.min_slides, None);
    assert_eq!(word_doc.expected_filenames, vec!["report.docx".to_owned()]);
    assert!(
        word_doc
            .required_items
            .iter()
            .all(|i| i.extension != "pptx")
    );
    let distilled =
        BriefContract::from_brief("把附件里的15页财报提炼成一份5页PPT");
    assert_eq!(distilled.min_slides, Some(5));
    let upper_bound =
        BriefContract::from_brief("做一个3页以内的PPT，不要超过5页");
    assert_eq!(upper_bound.min_slides, None);

    // 3. Multi-keyword quote contrast, `元` equivalence, English non-currency filter, and `of`/currency prefixes
    assert_eq!(
        extract_quote_fact("去年预算20万，今年预算改为50万").as_deref(),
        Some("50万")
    );
    assert_eq!(extract_quote_fact("Quote: 3 options"), None);
    assert_eq!(
        extract_quote_fact("Create a quote of $350,000").as_deref(),
        Some("350000")
    );
    assert_eq!(
        extract_quote_fact("报价 RMB 350,000").as_deref(),
        Some("350000")
    );
    assert!(quote_matches(&compact_text("报价：¥350,000"), "350000元"));
    assert!(quote_matches(&compact_text("总价 35万"), "350000元"));

    // 4. Date ranges are not pinned; dotted & English month formats match
    assert_eq!(
        extract_date_fact("复盘2025-01-01上线以来到2026-06-30的增长"),
        None
    );
    assert!(date_matches(
        &compact_text("September 15, 2026"),
        "2026-09-15"
    ));
    assert!(date_matches(&compact_text("2026.09.15"), "2026-09-15"));

    // 5. Explicit revocation in `BriefContract::evolve`
    let base = BriefContract::from_brief(
        "做 4 页 PPT 和一份报价表，报价 35 万，日期 2026-11-25",
    );
    let revoked = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "去掉具体日期，不用做报价表了，只做PPT",
    );
    assert!(!revoked.pinned_facts.contains_key("date"));
    assert_eq!(
        revoked.pinned_facts.get("quote").map(String::as_str),
        Some("35万")
    );
    assert!(revoked.required_items.iter().all(|i| i.extension != "xlsx"));

    // 6. PPTX ZIP-bomb preflight rejects oversized XML entries before rpptx parse
    let dir = std::env::temp_dir()
        .join(format!("flowy-pptx-bomb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bomb = dir.join("bomb.pptx");
    let huge_xml = format!("<root>{}</root>", " ".repeat(17 * 1024 * 1024));
    write_zip(&bomb, &[("ppt/slides/slide1.xml", &huge_xml)]);
    let err = verify_deck_file_with_shapes(&bomb, 1, &[], None)
        .err()
        .expect(
            "oversized XML inside pptx must be rejected before rpptx parse",
        );
    assert!(
        err.contains("budget") || err.contains("limit"),
        "unexpected err: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e1_regression_base_spaced_cjk_date_and_clean_filename() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    assert_eq!(base.min_slides, Some(3));
    assert_eq!(
        base.pinned_facts.get("quote").map(String::as_str),
        Some("30万")
    );
    assert_eq!(
        base.pinned_facts.get("date").map(String::as_str),
        Some("2026-11-27"),
        "CJK spaces around 年/月/日 must still extract date"
    );
    assert_eq!(
        base.expected_filenames,
        vec!["青禾项目报价汇报.pptx".to_owned()],
        "leading Chinese phrasing before filename must be stripped cleanly"
    );
}

#[test]
fn e1_regression_case1_and_case2_pending_proposal_never_overwrites_confirmed_quote()
 {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    // CASE 1: meeting record with "尚待确认"
    let c1 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "记一下刚才和客户沟通的会议记录：客户希望报价调整为 35 万元，尚待确认。",
    );
    let mut issues1 = Vec::new();
    c1.check_pinned_facts(
        "青禾项目报价表 总价 30 万元 日期 2026-11-27",
        &mut issues1,
    );
    assert!(
        issues1.is_empty(),
        "CASE 1 pending proposal must not overwrite confirmed 30万 quote: facts={:?} issues={issues1:?}",
        c1.pinned_facts
    );

    // CASE 2: spoken proposal with "先别改正式文件"
    let c2 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "客户口头说报价 35 万元，先别改正式文件，先记进会议纪要归档。",
    );
    let mut issues2 = Vec::new();
    c2.check_pinned_facts(
        "青禾项目报价表 总价 30 万元 日期 2026-11-27",
        &mut issues2,
    );
    assert!(
        issues2.is_empty(),
        "CASE 2 spoken proposal must not overwrite confirmed 30万 quote: facts={:?} issues={issues2:?}",
        c2.pinned_facts
    );

    // CASE 3: exact Qinghe phrasing "可考虑调整为"
    let c3 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "客户会议纪要：客户口头提到后续可考虑调整为 35 万元，但目前先按原方案归档记录。",
    );
    assert_eq!(
        c3.pinned_facts.get("quote").map(String::as_str),
        Some("30万")
    );
}

#[test]
fn e1_regression_case4_ppt_only_date_update_preserves_xlsx() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c4 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "只把青禾项目报价汇报.pptx 的汇报日期改成 2026 年 11 月 30 日，报价表不动",
    );
    let mut ppt_ok = Vec::new();
    c4.check_pinned_facts(
        "青禾项目报价汇报 报价 30 万元 日期 2026-11-30",
        &mut ppt_ok,
    );
    assert!(
        ppt_ok.is_empty(),
        "PPT updated to 2026-11-30 must pass: {ppt_ok:?}"
    );
    let mut ppt_stale = Vec::new();
    c4.check_pinned_facts(
        "青禾项目报价汇报 报价 30 万元 日期 2026-11-27",
        &mut ppt_stale,
    );
    assert!(
        ppt_stale.iter().any(|i| i.field == "brief_date"),
        "stale 2026-11-27 on updated PPT must be caught (date must be extracted despite CJK spaces): facts={:?}",
        c4.pinned_facts
    );
}

#[test]
fn e1_regression_case5_twin_pptx_clean_names_and_reject_wrong_filename() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c5 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
    );
    assert_eq!(
        c5.expected_filenames,
        vec![
            "青禾项目报价汇报.pptx".to_owned(),
            "青禾项目内部讨论稿.pptx".to_owned()
        ],
        "twin PPT filenames must be cleanly stripped without Chinese verb prefixes"
    );
    let mut wrong_issues = Vec::new();
    c5.check_filename(
        Path::new("totally_wrong_file.pptx"),
        "pptx",
        &mut wrong_issues,
    );
    assert!(
        wrong_issues.iter().any(|i| i.field == "brief_filename"),
        "totally_wrong_file.pptx must NEVER slip past multi-pptx filename check: {wrong_issues:?}"
    );
}

#[test]
fn e1_regression_case6_twin_pptx_split_dates_isolated_per_object() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c5 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
    );
    let c6 = BriefContract::evolve(
        Some(&c5.to_work_contract()),
        "仅把青禾项目报价汇报.pptx 的汇报日期改为 2026-12-02，青禾项目内部讨论稿.pptx 仍保持 2026-11-30",
    );
    let mut orig_issues = Vec::new();
    c6.check_pinned_facts(
        "青禾项目报价汇报 报价 30 万元 汇报日期 2026-12-02",
        &mut orig_issues,
    );
    assert!(
        orig_issues.is_empty(),
        "CASE 6: original PPT with 2026-12-02 must NOT be rejected as brief_date mismatch: {orig_issues:?}"
    );
}

#[test]
fn e1_regression_case7_ambiguous_quote_edit_must_not_corrupt_untouched_deliverables()
 {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c5 = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
    );
    let c7 = BriefContract::evolve(
        Some(&c5.to_work_contract()),
        "把刚才那份的报价改成 32 万元。",
    );
    let mut untouched_issues = Vec::new();
    c7.check_pinned_facts("青禾项目报价表 报价 30 万元", &mut untouched_issues);
    assert!(
        untouched_issues.is_empty(),
        "CASE 7: ambiguous edit without target must NOT globally overwrite 30万 quote: facts={:?} issues={untouched_issues:?}",
        c7.pinned_facts
    );
}

#[test]
fn multi_object_per_path_isolation_and_reply_to_object_fast_path() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c_rec = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "会议记录：客户口头提到报价可考虑 35 万元，尚待确认，先别改正式文件。",
    );
    let c_twin = BriefContract::evolve(
        Some(&c_rec.to_work_contract()),
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
    );
    let c_split = BriefContract::evolve(
        Some(&c_twin.to_work_contract()),
        "仅把青禾项目报价汇报.pptx 的汇报日期改为 2026-12-02，青禾项目内部讨论稿.pptx 仍保持 2026-11-30",
    );

    // Per-path check: xlsx keeps 2026-11-27, PPT#1 expects 2026-12-02, PPT#2 expects 2026-11-30.
    let mut xlsx_issues = Vec::new();
    c_split.check_pinned_facts_for_path(
        Path::new("青禾项目报价表.xlsx"),
        "报价 30 万元 日期 2026-11-27",
        &mut xlsx_issues,
    );
    assert!(
        xlsx_issues.is_empty(),
        "xlsx must keep 2026-11-27: {xlsx_issues:?}"
    );

    let mut ppt1_ok = Vec::new();
    c_split.check_pinned_facts_for_path(
        Path::new("青禾项目报价汇报.pptx"),
        "报价 30 万元 日期 2026-12-02",
        &mut ppt1_ok,
    );
    assert!(ppt1_ok.is_empty(), "PPT#1 expects 2026-12-02: {ppt1_ok:?}");

    let mut ppt1_stale = Vec::new();
    c_split.check_pinned_facts_for_path(
        Path::new("青禾项目报价汇报.pptx"),
        "报价 30 万元 日期 2026-11-30",
        &mut ppt1_stale,
    );
    assert!(
        ppt1_stale.iter().any(|i| i.field == "brief_date"),
        "PPT#1 with PPT#2's date must fail: {ppt1_stale:?}"
    );

    let mut ppt2_ok = Vec::new();
    c_split.check_pinned_facts_for_path(
        Path::new("青禾项目内部讨论稿.pptx"),
        "报价 30 万元 日期 2026-11-30",
        &mut ppt2_ok,
    );
    assert!(ppt2_ok.is_empty(), "PPT#2 expects 2026-11-30: {ppt2_ok:?}");

    // Ambiguous quote mutation without reply_to_object_id produces PendingCard::Disambiguation
    // listing all 3 writable deliverables and excluding the Record object.
    let wc = c_split.to_work_contract();
    let ambig = resolve_contract_sync(
        Some(&wc),
        "把刚才那份的报价改成 32 万元。",
        None,
        2_000,
    );
    let ResolveOutcome::Ambiguous {
        card:
            flowy_agent_core::PendingCard::Disambiguation {
                options,
                impact_boundary,
                allow_multi,
                ..
            },
        used_llm,
    } = ambig
    else {
        panic!("expected Ambiguous disambiguation card: {ambig:?}");
    };
    assert!(!used_llm);
    assert!(allow_multi);
    assert_eq!(
        options.len(),
        3,
        "2 PPTs + 1 XLSX, Record excluded: {options:?}"
    );
    assert!(impact_boundary.contains("只改所选"));
    assert!(options.iter().all(|o| !o.anchor_summary.is_empty()));

    // Explicit `reply_to_object_id` fast-path updates ONLY that object (0ms, no disambiguation).
    let ppt1_id = options
        .iter()
        .find(|o| o.label == "青禾项目报价汇报.pptx")
        .unwrap()
        .object_id
        .clone();
    let fast = resolve_contract_sync(
        Some(&wc),
        "把刚才那份的报价改成 32 万元。",
        Some(&ppt1_id),
        2_001,
    );
    let ResolveOutcome::Resolved {
        contract: updated,
        target_object_ids,
        used_llm,
    } = fast
    else {
        panic!("reply_to_object_id must take 0ms fast-path: {fast:?}");
    };
    assert!(!used_llm);
    assert_eq!(target_object_ids, vec![ppt1_id.clone()]);
    let updated_wc = updated.to_work_contract();
    assert_eq!(
        updated_wc
            .confirmed_facts_for(&ppt1_id)
            .get("quote")
            .map(String::as_str),
        Some("32万")
    );
    let ppt2_id = options
        .iter()
        .find(|o| o.label == "青禾项目内部讨论稿.pptx")
        .unwrap()
        .object_id
        .clone();
    assert_eq!(
        updated_wc
            .confirmed_facts_for(&ppt2_id)
            .get("quote")
            .map(String::as_str),
        Some("30万"),
        "sibling deliverable must stay untouched at 30万"
    );
}

#[test]
fn contract_and_resolver_handle_utf8_dots_stale_overrides_all_scope_mixed_clauses_and_records()
 {
    // 1. Trailing dots before extension on multibyte UTF-8 stems must never panic.
    let dotted =
        BriefContract::from_brief("请做一份青禾方案..pptx 和 foo..pptx");
    assert!(
        dotted
            .expected_filenames
            .iter()
            .any(|n| n == "青禾方案.pptx"),
        "expected clean UTF-8 stem: {:?}",
        dotted.expected_filenames
    );
    assert!(
        dotted.expected_filenames.iter().any(|n| n == "foo.pptx"),
        "expected clean ASCII stem: {:?}",
        dotted.expected_filenames
    );

    // 2. First-turn pending proposal must stay isolated in a Record, not pinned_facts.
    let first_proposal = resolve_contract_sync(
        None,
        "会议记录：客户口头提到报价 35 万元，尚待确认，先别改正式文件。",
        None,
        10,
    );
    let ResolveOutcome::Resolved {
        contract: rec_only, ..
    } = first_proposal
    else {
        panic!("first-turn proposal must resolve into a Record");
    };
    assert!(
        rec_only.pinned_facts.is_empty(),
        "pending proposal must not leak into pinned_facts on turn 1"
    );
    assert!(
        rec_only
            .objects
            .iter()
            .any(|o| o.kind == flowy_agent_core::TrackedObjectKind::Record)
    );

    // 3. Single-deliverable stale override must be cleared by subsequent global update.
    let single = BriefContract::from_brief("做一份青禾汇报.pptx，报价 30 万元");
    let targeted = BriefContract::evolve(
        Some(&single.to_work_contract()),
        "把青禾汇报.pptx 的报价改成 32 万元",
    );
    let global_next = BriefContract::evolve(
        Some(&targeted.to_work_contract()),
        "报价改成 35 万元",
    );
    let global_wc = global_next.to_work_contract();
    let single_id = &global_wc.objects[0].object_id;
    assert_eq!(
        global_wc
            .confirmed_facts_for(single_id)
            .get("quote")
            .map(String::as_str),
        Some("35万"),
        "stale per-object override must not shadow subsequent global update"
    );

    // 4. "全部文件的汇报日期..." must update BOTH xlsx and pptx (not get hijacked by "汇报").
    let pair = BriefContract::from_brief(
        "做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27",
    );
    let all_date = BriefContract::evolve(
        Some(&pair.to_work_contract()),
        "全部文件的汇报日期都改成 2026-12-01",
    );
    let all_wc = all_date.to_work_contract();
    for obj in all_wc.writable_deliverables() {
        assert_eq!(
            all_wc
                .confirmed_facts_for(&obj.object_id)
                .get("date")
                .map(String::as_str),
            Some("2026-12-01"),
            "all-objects date update must reach {}",
            obj.object_id
        );
    }

    // 5. Mixed clause ("仅把 A 日期改 12-02，报价改成 32 万") must NOT silently drop the unscoped quote.
    let mixed = resolve_contract_sync(
        Some(&all_wc),
        "仅把青禾项目报价汇报.pptx 的汇报日期改为 2026-12-02，报价改成 32 万元",
        None,
        20,
    );
    let ResolveOutcome::Resolved {
        contract: mixed_c, ..
    } = mixed
    else {
        panic!(
            "mixed clause on 1 pptx + 1 xlsx should apply unscoped quote: {mixed:?}"
        );
    };
    assert_eq!(
        mixed_c.pinned_facts.get("quote").map(String::as_str),
        Some("32万"),
        "unscoped quote in second clause must not be dropped"
    );

    // 6. Ambiguous prompt that also introduces a new file must build options from persisted `prev`
    //    so selecting any option succeeds instead of failing with `card_selection_invalid`.
    let with_twin_ambig = resolve_contract_sync(
        Some(&all_wc),
        "另做一份青禾内部稿.pptx，把刚才那份的报价改成 32 万元",
        None,
        30,
    );
    if let ResolveOutcome::Ambiguous {
        card: flowy_agent_core::PendingCard::Disambiguation { options, .. },
        ..
    } = with_twin_ambig
    {
        for opt in &options {
            assert!(
                super::apply_disambiguation_selection(
                    &all_wc,
                    "把刚才那份的报价改成 32 万元",
                    std::slice::from_ref(&opt.object_id),
                    31,
                )
                .is_ok(),
                "every option on disambiguation card must be valid against persisted prev: {}",
                opt.object_id
            );
        }
    } else {
        panic!("expected Ambiguous for demonstrative mutation");
    }

    // 7. Revoking date/quote must NOT touch Record archive overrides, and invalid
    //    `reply_to_object_id` must fail closed to Ambiguous instead of overwriting globally.
    let with_rec = BriefContract::evolve(
        Some(&all_wc),
        "会议记录：客户口头说报价 35 万元，日期 2026-12-05，尚待确认。",
    );
    let rec_wc = with_rec.to_work_contract();
    let rec_id = rec_wc
        .objects
        .iter()
        .find(|o| o.kind == flowy_agent_core::TrackedObjectKind::Record)
        .unwrap()
        .object_id
        .clone();
    let revoked = BriefContract::evolve(Some(&rec_wc), "去掉报价，去掉日期");
    let rec_after = revoked
        .objects
        .iter()
        .find(|o| o.object_id == rec_id)
        .unwrap();
    assert_eq!(
        rec_after.overrides.get("quote").map(|f| f.value.as_str()),
        Some("35万"),
        "Record archive overrides must survive deliverable fact revocation"
    );
    let bad_reply = resolve_contract_sync(
        Some(&rec_wc),
        "把报价改成 32 万元",
        Some(&rec_id),
        40,
    );
    assert!(
        matches!(bad_reply, ResolveOutcome::Ambiguous { .. }),
        "targeting a Record via reply_to_object_id must fail closed to Ambiguous"
    );
}

fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        for (name, body) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn append_zip_entries(path: &Path, extra: &[(&str, &[u8])]) {
    use std::io::Read;
    let orig = std::fs::read(path).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(orig)).unwrap();
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx).unwrap();
            let name = entry.name().to_owned();
            if entry.is_dir() {
                writer
                    .add_directory(name, SimpleFileOptions::default())
                    .unwrap();
            } else {
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                writer
                    .start_file(name, SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(&data).unwrap();
            }
        }
        for (name, body) in extra {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body).unwrap();
        }
        writer.finish().unwrap();
    }
    std::fs::write(path, buf.into_inner()).unwrap();
}

#[test]
fn pptx_embedded_chart_validates_pinned_facts_errors_corrupt_empty_and_limits()
{
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-pptx-chart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let base_anchors = [
        anchor("S0-title", "Q3 销售汇报"),
        anchor("S0-body", "核心区域走势见附图"),
    ];
    let contract =
        BriefContract::from_brief("请制作1页 Q3 销售汇报，报价 35 万");

    // 0) Benign PPTX without embeddings stays identical (no extra chart snippets).
    let plain_deck = root.join("plain.pptx");
    crate::pptx::write_deck(
        &plain_deck,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    let plain_verified =
        verify_deck_file_with_shapes(&plain_deck, 1, &base_anchors, None)
            .unwrap();
    assert!(plain_verified.report.ok);
    assert_eq!(plain_verified.shapes.len(), 2);

    // 1) Valid embedded chart xlsx passes and exposes chart data for pinned-fact checks & L3 snippets.
    let chart_ok_xlsx = build_zip_bytes(&[
        ("xl/workbook.xml", b"<workbook><sheets><sheet name=\"Sales\" sheetId=\"1\"/></sheets></workbook>"),
        (
            "xl/sharedStrings.xml",
            b"<sst><si><t>Region</t></si><si><t>Quote</t></si><si><t>East</t></si></sst>",
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>350000</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let deck_chart_ok = root.join("chart-ok.pptx");
    crate::pptx::write_deck(
        &deck_chart_ok,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    append_zip_entries(
        &deck_chart_ok,
        &[(
            "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx",
            &chart_ok_xlsx,
        )],
    );
    let ok_verified = verify_deck_file_with_shapes(
        &deck_chart_ok,
        1,
        &base_anchors,
        Some(&contract),
    )
    .unwrap();
    assert!(
        ok_verified.report.ok,
        "pinned quote 350000 inside embedded chart must satisfy 35万 contract: {:?}",
        ok_verified.report.issues
    );
    assert!(
        ok_verified
            .shapes
            .iter()
            .any(|(name, val)| name.starts_with("chart:")
                && val.contains("350000")),
        "chart summary snippet must be appended to VerifiedDeck.shapes for L3 probe"
    );

    // Contract with missing pinned fact (neither slide nor embedded chart contains 48万) fails.
    let missing_fact_contract =
        BriefContract::from_brief("请制作1页 Q3 销售汇报，报价 48 万");
    let missing_fact_verified = verify_deck_file_with_shapes(
        &deck_chart_ok,
        1,
        &base_anchors,
        Some(&missing_fact_contract),
    )
    .unwrap();
    assert!(!missing_fact_verified.report.ok);
    assert!(
        missing_fact_verified
            .report
            .issues
            .iter()
            .any(|i| i.code == VALUE_MISMATCH && i.field == "brief_quote")
    );

    // 2) Embedded chart with Excel error cells (`t="e"` and cached error literals) hard fails with STRUCTURE.
    let chart_err_xlsx = build_zip_bytes(&[
        ("xl/workbook.xml", b"<workbook><sheets><sheet name=\"Data\" sheetId=\"1\"/></sheets></workbook>"),
        (
            "xl/worksheets/sheet1.xml",
            br#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>East</t></is></c><c r="B1" t="e"><f>1/0</f><v>#DIV/0!</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>West</t></is></c><c r="B2"><v>#REF!</v></c></row><row r="3"><c r="A3" t="e"/></row></sheetData></worksheet>"#,
        ),
    ]);
    let deck_chart_err = root.join("chart-err.pptx");
    crate::pptx::write_deck(
        &deck_chart_err,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    append_zip_entries(
        &deck_chart_err,
        &[(
            "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx",
            &chart_err_xlsx,
        )],
    );
    let err_verified =
        verify_deck_file_with_shapes(&deck_chart_err, 1, &base_anchors, None)
            .unwrap();
    assert!(!err_verified.report.ok);
    assert!(
        err_verified.report.issues.iter().any(|i| {
            i.code == STRUCTURE
                && i.field == "chart:Microsoft_Excel_Worksheet1.xlsx!Data!B1"
                && ui_key(i.code) == "verify.structure"
        }),
        "t=\"e\" #DIV/0! error cell must emit STRUCTURE: {:?}",
        err_verified.report.issues
    );
    assert!(
        err_verified.report.issues.iter().any(|i| {
            i.code == STRUCTURE
                && i.field == "chart:Microsoft_Excel_Worksheet1.xlsx!Data!B2"
        }),
        "cached #REF! literal must emit STRUCTURE: {:?}",
        err_verified.report.issues
    );
    assert!(
        err_verified.report.issues.iter().any(|i| {
            i.code == STRUCTURE
                && i.field == "chart:Microsoft_Excel_Worksheet1.xlsx!Data!A3"
        }),
        "bare t=\"e\" cell without <v> must emit STRUCTURE: {:?}",
        err_verified.report.issues
    );

    // 3) Corrupted embedded .xlsx bytes fail closed cleanly with STRUCTURE.
    let deck_chart_corrupt = root.join("chart-corrupt.pptx");
    crate::pptx::write_deck(
        &deck_chart_corrupt,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    append_zip_entries(
        &deck_chart_corrupt,
        &[(
            "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx",
            b"not-a-valid-xlsx-zip",
        )],
    );
    let corrupt_verified = verify_deck_file_with_shapes(
        &deck_chart_corrupt,
        1,
        &base_anchors,
        None,
    )
    .unwrap();
    assert!(!corrupt_verified.report.ok);
    assert!(
        corrupt_verified.report.issues.iter().any(|i| {
            i.code == STRUCTURE
                && i.field == "chart:Microsoft_Excel_Worksheet1.xlsx"
        }),
        "corrupted embedded xlsx must fail with STRUCTURE: {:?}",
        corrupt_verified.report.issues
    );

    // 4) Empty embedded .xlsx fails closed with chart:<entry>:empty.
    let chart_empty_xlsx = build_zip_bytes(&[
        ("xl/workbook.xml", b"<workbook><sheets><sheet name=\"Sheet1\" sheetId=\"1\"/></sheets></workbook>"),
        ("xl/worksheets/sheet1.xml", b"<worksheet><sheetData/></worksheet>"),
    ]);
    let deck_chart_empty = root.join("chart-empty.pptx");
    crate::pptx::write_deck(
        &deck_chart_empty,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    append_zip_entries(
        &deck_chart_empty,
        &[(
            "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx",
            &chart_empty_xlsx,
        )],
    );
    let empty_verified =
        verify_deck_file_with_shapes(&deck_chart_empty, 1, &base_anchors, None)
            .unwrap();
    assert!(!empty_verified.report.ok);
    assert!(
        empty_verified.report.issues.iter().any(|i| {
            i.code == STRUCTURE
                && i.field == "chart:Microsoft_Excel_Worksheet1.xlsx:empty"
        }),
        "empty embedded xlsx must fail with STRUCTURE: {:?}",
        empty_verified.report.issues
    );

    // 5) More than MAX_EMBEDDED_XLSX_FILES (32) embedded workbooks fails closed with chart_archive_limit.
    let deck_too_many = root.join("chart-too-many.pptx");
    crate::pptx::write_deck(
        &deck_too_many,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    let names: Vec<String> = (1..=33)
        .map(|i| format!("ppt/embeddings/chart_{i:02}.xlsx"))
        .collect();
    let extras: Vec<(&str, &[u8])> = names
        .iter()
        .map(|n| (n.as_str(), chart_ok_xlsx.as_slice()))
        .collect();
    append_zip_entries(&deck_too_many, &extras);
    let limit_verified =
        verify_deck_file_with_shapes(&deck_too_many, 1, &base_anchors, None)
            .unwrap();
    assert!(!limit_verified.report.ok);
    assert!(
        limit_verified
            .report
            .issues
            .iter()
            .any(|i| i.code == STRUCTURE && i.field == "chart_archive_limit"),
        "exceeding MAX_EMBEDDED_XLSX_FILES must emit chart_archive_limit: {:?}",
        limit_verified.report.issues
    );

    // 6) Cumulative uncompressed byte limit across embedded `.xlsx` entries (> 16 MiB)
    //    triggers `chart_archive_limit` without OOM.
    let deck_too_big = root.join("chart-too-big.pptx");
    crate::pptx::write_deck(
        &deck_too_big,
        "Q3 销售汇报",
        &["核心区域走势见附图".to_owned()],
    )
    .unwrap();
    let nine_mib = vec![b'x'; 9 * 1024 * 1024];
    append_zip_entries(
        &deck_too_big,
        &[
            ("ppt/embeddings/b_chart.xlsx", &nine_mib),
            ("ppt/embeddings/a_chart.xlsx", &nine_mib),
        ],
    );
    let size_limit_verified =
        verify_deck_file_with_shapes(&deck_too_big, 1, &base_anchors, None)
            .unwrap();
    assert!(!size_limit_verified.report.ok);
    assert!(
        size_limit_verified
            .report
            .issues
            .iter()
            .any(|i| i.code == STRUCTURE && i.field == "chart_archive_limit"),
        "exceeding MAX_EMBEDDED_XLSX_BYTES must emit chart_archive_limit: {:?}",
        size_limit_verified.report.issues
    );
    // Sorted order processes `a_chart.xlsx` first (9 MiB, corrupt zip -> chart:a_chart.xlsx)
    // and hits the 16 MiB cumulative limit on `b_chart.xlsx`.
    assert!(
        size_limit_verified
            .report
            .issues
            .iter()
            .any(|i| i.code == STRUCTURE && i.field == "chart:a_chart.xlsx"),
        "entries must be sorted deterministically: {:?}",
        size_limit_verified.report.issues
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn finalize_report_summary_aggregates_grouped_codes_and_preserves_issues()
{
    let ok_report = VerifyReport {
        artifact: "ok.pptx".to_owned(),
        anchor: "shape_name",
        ok: true,
        issues: Vec::new(),
    };
    assert_eq!(
        format_verification_summary(&ok_report),
        "verification passed"
    );

    let grouped_report = VerifyReport {
        artifact: "bad.pptx".to_owned(),
        anchor: "shape_name",
        ok: false,
        issues: vec![
            VerifyIssue {
                code: ANCHOR_MISSING,
                field: "S0-title".to_owned(),
            },
            VerifyIssue {
                code: STRUCTURE,
                field: "anchors".to_owned(),
            },
            VerifyIssue {
                code: ANCHOR_MISSING,
                field: "S1-title".to_owned(),
            },
            VerifyIssue {
                code: ANCHOR_MISSING,
                field: "S2-title".to_owned(),
            },
            VerifyIssue {
                code: ANCHOR_MISSING,
                field: "S3-title".to_owned(),
            },
            VerifyIssue {
                code: ANCHOR_MISSING,
                field: "S4-title".to_owned(),
            },
        ],
    };
    assert_eq!(
        format_verification_summary(&grouped_report),
        "verification failed: 5x ANCHOR_MISSING (S0-title, S1-title, S2-title, +2 more), 1x STRUCTURE (anchors)"
    );

    // Verify end-to-end through `verify_deck` -> `finalize_report`.
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-summary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let deck = root.join("deck.pptx");
    crate::pptx::write_deck(
        &deck,
        "Summary",
        &["slide 1".to_owned(), "slide 2".to_owned()],
    )
    .unwrap();
    let tool = definition(None);
    let ToolExecutionResult::Success { value, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-summary".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "deck.pptx",
                "slides": 2,
                "anchors": [
                    {"anchor": "S0-title", "value": "Summary"},
                    {"anchor": "S0-body", "value": "slide 1"},
                    {"anchor": "S1-title", "value": "Summary · 2"},
                    {"anchor": "S1-body", "value": "slide 2"},
                    {"anchor": "missing_a", "value": "1"},
                    {"anchor": "missing_b", "value": "2"},
                    {"anchor": "missing_c", "value": "3"},
                    {"anchor": "missing_d", "value": "4"},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured report");
    };
    assert_eq!(value["ok"], false);
    assert_eq!(
        value["summary"],
        "verification failed: 4x ANCHOR_MISSING (missing_a, missing_b, missing_c, +1 more)"
    );
    assert_eq!(value["issues"].as_array().unwrap().len(), 4);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn provenance_sha256_prefix_case_insensitivity_and_strict_64_hex_validation() {
    let root = std::env::temp_dir()
        .join(format!("flowy-prov-sha256-fmt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let data = root.join("data.csv");
    std::fs::write(&data, b"k,v\na,1\n").unwrap();
    let actual = delivery::hash_bytes(b"k,v\na,1\n");
    assert_eq!(actual.len(), 64);

    let claim = |sha: &str| ProvenanceClaim {
        field: "chart_data".to_owned(),
        kind: super::provenance::ProvenanceKind::UserFile,
        path: Some("data.csv".to_owned()),
        sha256: Some(sha.to_owned()),
        note: None,
    };

    // Valid forms: bare 64-hex, `sha256:<64hex>`, and uppercase `SHA256:<64HEX>`.
    for valid in [
        actual.clone(),
        format!("sha256:{actual}"),
        format!("SHA256:{}", actual.to_ascii_uppercase()),
        format!("  Sha256:{actual}  "),
    ] {
        let eval = evaluate_provenance(&[claim(&valid)], Some(&root));
        assert!(
            eval.issues.is_empty(),
            "valid sha256 {valid:?} must pass: {eval:?}"
        );
    }

    // Mismatched valid 64-hex with `sha256:` prefix fails closed.
    let flipped = if let Some(rest) = actual.strip_prefix('0') {
        format!("sha256:1{rest}")
    } else {
        format!("sha256:0{}", &actual[1..])
    };
    let mismatch = evaluate_provenance(&[claim(&flipped)], Some(&root));
    assert_eq!(
        mismatch.issues,
        vec![VerifyIssue {
            code: PROVENANCE_INVALID,
            field: "chart_data".to_owned(),
        }]
    );

    // Malformed values (empty after prefix, wrong length, double prefix, non-hex 'g', UTF-8).
    let non_hex_64 = format!("{}g", &actual[..63]);
    let double_prefix_64 = format!("sha256:sha256:{}", &actual[..57]);
    for bad in [
        "sha256:",
        "SHA256:",
        "sha256:abc",
        &format!("sha256:sha256:{actual}"),
        &double_prefix_64,
        &non_hex_64,
        &format!("sha256:{non_hex_64}"),
        "中文sha256:abcd",
    ] {
        let eval = evaluate_provenance(&[claim(bad)], Some(&root));
        assert_eq!(
            eval.issues,
            vec![VerifyIssue {
                code: PROVENANCE_INVALID,
                field: "chart_data".to_owned(),
            }],
            "malformed sha256 {bad:?} must fail closed with PROVENANCE_INVALID"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn evaluate_provenance_supports_windows_extended_deep_paths() {
    use flowy_core::persistence::{
        atomic_write_durable, windows_extended_path,
    };

    let base = std::env::temp_dir()
        .join(format!("flowy-prov-deep-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mut deep_ws = base.clone();
    for i in 0..7 {
        deep_ws.push(format!("seg_{i}_123456789012345678901234567890"));
    }
    let data_file = deep_ws.join("metrics_source.csv");
    assert!(
        data_file.to_string_lossy().len() > 265,
        "test path must exceed 265 chars: {}",
        data_file.display()
    );
    atomic_write_durable(&data_file, b"quarter,revenue\nQ1,420\n")
        .expect("write deep provenance source");
    let actual_hash =
        delivery::hash_regular_file_streaming(&data_file, 1024 * 1024, None)
            .expect("hash deep source");

    let make_claim = |path: &str, sha256: Option<String>| ProvenanceClaim {
        field: "revenue_kpi".to_owned(),
        kind: super::provenance::ProvenanceKind::UserFile,
        path: Some(path.to_owned()),
        sha256,
        note: None,
    };

    // Positive: relative & absolute deep-path claims with valid hash pass.
    for path_arg in [
        "metrics_source.csv".to_owned(),
        data_file.display().to_string(),
    ] {
        let ok = evaluate_provenance(
            &[make_claim(&path_arg, Some(actual_hash.clone()))],
            Some(&deep_ws),
        );
        assert!(
            ok.issues.is_empty(),
            "deep provenance claim ({path_arg}) must pass: {ok:?}"
        );
    }

    // Hostile: digest mismatch and missing deep file fail closed with PROVENANCE_INVALID.
    let bad_hash = if let Some(rest) = actual_hash.strip_prefix('0') {
        format!("1{rest}")
    } else {
        format!("0{}", &actual_hash[1..])
    };
    let mismatch = evaluate_provenance(
        &[make_claim("metrics_source.csv", Some(bad_hash))],
        Some(&deep_ws),
    );
    assert_eq!(
        mismatch.issues,
        vec![VerifyIssue {
            code: PROVENANCE_INVALID,
            field: "revenue_kpi".to_owned(),
        }]
    );

    let missing = evaluate_provenance(
        &[make_claim("missing_deep.csv", None)],
        Some(&deep_ws),
    );
    assert_eq!(
        missing.issues,
        vec![VerifyIssue {
            code: PROVENANCE_INVALID,
            field: "revenue_kpi".to_owned(),
        }]
    );

    let _ = std::fs::remove_file(windows_extended_path(&data_file));
    let mut cur = deep_ws.as_path();
    while cur != base.as_path() {
        let _ = std::fs::remove_dir(windows_extended_path(cur));
        let Some(parent) = cur.parent() else { break };
        cur = parent;
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn verify_deck_accepts_crlf_and_blank_line_round_trip_while_rejecting_real_mismatch()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-verify-crlf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let deck = root.join("q4_crlf.pptx");
    let body0 = "【要点】Q4 总结\r\n\r\n1. 营收 +12%\r\n2. 质量提升";
    let body1 = "【计划】\n· 指标 A\n\n· 指标 B";
    crate::pptx::write_deck(
        &deck,
        "Q4 复盘",
        &[body0.to_owned(), body1.to_owned()],
    )
    .unwrap();

    let tool = definition(None);
    // Positive: exact CRLF + blank-line body passes verify_deck cleanly.
    let ToolExecutionResult::Success { value: ok_val, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-crlf-ok".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "q4_crlf.pptx",
                "slides": 2,
                "anchors": [
                    {"anchor": "S0-title", "value": "Q4 复盘"},
                    {"anchor": "S0-body", "value": body0},
                    {"anchor": "S1-title", "value": "Q4 复盘 · 2"},
                    {"anchor": "S1-body", "value": body1},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured verify_deck report");
    };
    assert_eq!(ok_val["ok"], true, "CRLF round-trip must pass: {ok_val}");
    assert_eq!(ok_val["next_action"], "publish");

    // Hostile: real content mismatch STILL fails closed with VALUE_MISMATCH.
    let ToolExecutionResult::Success { value: bad_val, .. } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-crlf-bad".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: json!({
                "path": "q4_crlf.pptx",
                "slides": 2,
                "anchors": [
                    {"anchor": "S0-title", "value": "Q4 复盘"},
                    {"anchor": "S0-body", "value": "【要点】Q4 总结\r\n\r\n1. 营收 +99%\r\n2. 质量提升"},
                    {"anchor": "S1-title", "value": "Q4 复盘 · 2"},
                    {"anchor": "S1-body", "value": body1},
                ],
            }),
        },
        tool_context(&root),
    )
    .await
    else {
        panic!("expected structured verify_deck report");
    };
    assert_eq!(bad_val["ok"], false, "real content mismatch must fail");
    assert_eq!(bad_val["issues"][0]["code"], VALUE_MISMATCH);
    assert_eq!(bad_val["issues"][0]["field"], "S0-body");

    let _ = std::fs::remove_dir_all(&root);
}
