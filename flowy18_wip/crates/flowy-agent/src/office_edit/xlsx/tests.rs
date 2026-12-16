use super::{Package, Query, edit, inspect};
use rust_xlsxwriter::{Format, Formula, Workbook};
use serde_json::{Value, json};

fn fixture() -> Package {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("Data").unwrap();
    sheet.write(0, 0, "shared").unwrap();
    sheet.write(1, 0, "shared").unwrap();
    sheet
        .write_with_format(0, 1, 2, &Format::new().set_bold())
        .unwrap();
    sheet
        .write_formula(0, 2, Formula::new("=B1*4").set_result("8"))
        .unwrap();
    sheet
        .merge_range(1, 1, 1, 2, "Merged", &Format::new())
        .unwrap();
    book.add_worksheet()
        .set_name("Total")
        .unwrap()
        .write_formula(0, 0, Formula::new("=Data!C1+1").set_result("9"))
        .unwrap();
    Package::open(&book.save_to_buffer().unwrap(), "xlsx").unwrap()
}

fn cell(summary: &Value, sheet: &str, cell: &str) -> Value {
    summary["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["sheet"] == sheet && v["cell"] == cell)
        .unwrap()["value"]
        .clone()
}

#[test]
fn preserve_styles_and_shared_strings_recalculate_across_sheets() {
    let mut pkg = fixture();
    let before = inspect(&pkg, &Query::default()).unwrap();
    assert!(before["editable"].as_bool().unwrap());
    let counts=edit(&mut pkg,&[
        json!({"type":"set_cell","sheet":"Data","cell":"A1","value":"=a&b"}),
        json!({"type":"set_cell","sheet":"Data","cell":"B1","value":5}),
        json!({"type":"append_rows","sheet":"Data","rows":[["中文",true]]}),
        json!({"type":"set_range","sheet":"Data","range":"D1:E1","values":[[9,4]]}),
        json!({"type":"set_formula","sheet":"Data","cell":"F1","formula":"=D1-E1"}),
    ]).unwrap();
    assert_eq!(counts["formulas_recalculated"], 3);
    let output = Package::open(&pkg.finish().unwrap(), "xlsx").unwrap();
    let after = inspect(&output, &Query::default()).unwrap();
    assert_eq!(cell(&after, "Data", "A1"), "=a&b");
    assert_eq!(cell(&after, "Data", "A2"), "shared");
    assert_eq!(cell(&after, "Data", "C1")["cached"], 20.0);
    assert_eq!(cell(&after, "Total", "A1")["cached"], 21.0);
    assert_eq!(cell(&after, "Data", "F1")["cached"], 5.0);
    assert_eq!(cell(&after, "Data", "A3"), "中文");
    assert!(
        output
            .xml("xl/worksheets/sheet1.xml")
            .unwrap()
            .contains("r=\"B1\" s=\"1\"")
    );
}

#[test]
fn clear_preserves_style_and_blank_reference() {
    let mut pkg = fixture();
    edit(
        &mut pkg,
        &[json!({"type":"clear_cell","sheet":"Data","cell":"B1"})],
    )
    .unwrap();
    assert!(
        pkg.xml("xl/worksheets/sheet1.xml")
            .unwrap()
            .contains("r=\"B1\" s=\"1\"/>")
    );
    let summary = inspect(&pkg, &Query::default()).unwrap();
    assert!(cell(&summary, "Data", "B1").is_null());
    assert_eq!(cell(&summary, "Total", "A1")["cached"], 1.0);
}

#[test]
fn refuse_bad_batch_before_replacing_parts() {
    let first =
        json!({"type":"set_cell","sheet":"Data","cell":"A2","value":"changed"});
    for bad in [
        first.clone(),
        json!({"type":"set_range","sheet":"Data","range":"A1:B1","values":[[1]]}),
        json!({"type":"clear_cell","sheet":"Data","cell":"C2"}),
        json!({"type":"set_formula","sheet":"Data","cell":"B1","formula":"=C1"}),
        json!({"type":"set_formula","sheet":"Data","cell":"B1","formula":"=UNKNOWN(A1)"}),
        json!({"type":"set_formula","sheet":"Data","cell":"B1","formula":"=[x.xlsx]Data!B1"}),
        json!({"type":"set_cell","sheet":"Data","cell":"B1","value":1,"extra":"ignored?"}),
    ] {
        let mut pkg = fixture();
        assert!(
            edit(&mut pkg, &[first.clone(), bad.clone()]).is_err(),
            "{bad}"
        );
        assert!(pkg.changes.is_empty());
    }
}

#[test]
fn unknown_source_formula_blocks_even_a_different_sheet_and_corrupt_cache_is_refused()
 {
    let mut pkg = fixture();
    let part = "xl/worksheets/sheet1.xml";
    let xml = pkg.xml(part).unwrap().replace("B1*4", "UNKNOWN(B1)");
    pkg.replace(part, xml).unwrap();
    let query = Query {
        sheet: Some("Total".into()),
        ..Query::default()
    };
    let result = inspect(&pkg, &query).unwrap();
    assert_eq!(result["editable"], false);
    assert_eq!(result["issues"][0]["sheet"], "Data");
    assert_eq!(result["issues"][0]["cell"], "C1");
    assert_eq!(result["issues"][0]["code"], "UNSUPPORTED_FORMULA");
    assert!(edit(&mut pkg,&[json!({"type":"set_cell","sheet":"Total","cell":"A3","value":"text"})]).is_err());
    let mut damaged = fixture();
    let xml = damaged.xml(part).unwrap().replace("<v>8</v>", "<v>123</v>");
    damaged.replace(part, xml).unwrap();
    let bytes = damaged.finish().unwrap();
    assert!(crate::verify::validate_edit_candidate(&bytes, "xlsx").is_err());
}

fn median_fixture(expr: &str, cache: &str) -> Package {
    let mut book = Workbook::new();
    let s = book.add_worksheet().set_name("明细").unwrap();
    s.write(0, 0, 2).unwrap();
    s.write(1, 0, 4).unwrap();
    s.write_formula(0, 1, Formula::new("=A1*2").set_result("4"))
        .unwrap();
    let t = book.add_worksheet().set_name("Total").unwrap();
    t.write_formula(0, 0, Formula::new(expr).set_result(cache))
        .unwrap();
    t.write_formula(0, 1, Formula::new("=A1+1").set_result("5"))
        .unwrap();
    Package::open(&book.save_to_buffer().unwrap(), "xlsx").unwrap()
}

const MEDIAN: &str = "=MEDIAN('明细'!$B$1:$B$10)";

#[test]
fn existing_median_preserves_xml_after_dependency_analysis() {
    let mut pkg = median_fixture(MEDIAN, "4");
    let before = inspect(&pkg, &Query::default()).unwrap();
    assert_eq!(before["editable"], true, "{before}");
    let part = "xl/worksheets/sheet2.xml";
    let original = pkg.xml(part).unwrap().to_owned();
    let result = edit(
        &mut pkg,
        &[json!({"type":"set_cell","sheet":"明细","cell":"A2","value":12})],
    );
    let summary = result.unwrap();
    assert_eq!(summary["formulas_preserved_cache_verified"], 1);
    assert_eq!(pkg.xml(part).unwrap(), original);
    let bytes = pkg.finish().unwrap();
    crate::verify::validate_edit_candidate(&bytes, "xlsx").unwrap();
    let check =
        crate::verify::ooxml_spreadsheet_checks::run_xlsx_four_state_checks(
            std::path::Path::new("copy.xlsx"),
            &bytes,
        );
    assert!(
        check.outcomes.iter().any(|entry| entry.check_name
            == "xlsx_formula_cache"
            && matches!(entry.outcome, flowy_agent_store::CheckOutcome::Pass))
    );
}

#[test]
fn dependency_analysis_accepts_the_same_if_and_comparison_as_calculation() {
    let mut pkg = median_fixture(MEDIAN, "4");
    let part = "xl/worksheets/sheet2.xml";
    let xml = pkg.xml(part).unwrap().replace("A1+1", "IF(A1=4,5,0)");
    assert_ne!(pkg.xml(part).unwrap(), xml);
    pkg.replace(part, xml.clone()).unwrap();
    let summary = edit(
        &mut pkg,
        &[json!({"type":"set_cell","sheet":"明细","cell":"C1","value":7})],
    )
    .unwrap();
    assert_eq!(summary["formulas_preserved_cache_verified"], 1);
    assert_eq!(pkg.xml(part).unwrap(), xml);
    assert!(
        edit(
            &mut pkg,
            &[json!({"type":"set_cell","sheet":"明细","cell":"B1","value":8})]
        )
        .is_err()
    );
}

#[test]
fn affected_median_or_downstream_blocks_the_entire_batch() {
    for op in [
        json!({"type":"set_cell","sheet":"明细","cell":"B2","value":4}),
        json!({"type":"set_cell","sheet":"明细","cell":"A1","value":3}),
        json!({"type":"append_rows","sheet":"明细","rows":[[1,4]]}),
        json!({"type":"clear_cell","sheet":"Total","cell":"A1"}),
        json!({"type":"set_formula","sheet":"Total","cell":"B1","formula":"=1+2"}),
        json!({"type":"set_formula","sheet":"Total","cell":"C1","formula":"=A1*2"}),
        json!({"type":"set_formula","sheet":"Total","cell":"D1","formula":"=MEDIAN(明细!B1)"}),
    ] {
        let mut pkg = median_fixture(MEDIAN, "4");
        let err = edit(
            &mut pkg,
            &[
                json!({"type":"set_cell","sheet":"明细","cell":"C2","value":8}),
                op.clone(),
            ],
        )
        .unwrap_err();
        let super::Failure::Blocked(v) = err else {
            panic!("{err:?}")
        };
        assert!(
            matches!(
                v["issues"][0]["code"].as_str(),
                Some("PRESERVED_FORMULA_AFFECTED" | "PRESERVE_ONLY_FORMULA")
            ),
            "{op} {v}"
        );
        assert!(pkg.changes.is_empty());
    }
}

#[test]
fn reject_unproven_preservation_before_patching() {
    for (expr, cache) in [
        (MEDIAN, "99"),
        ("=MEDIAN(INDIRECT(\"A1\"))", "4"),
        ("=MEDIAN(UnknownName)", "4"),
        ("=MEDIAN(明细!B1:B50001)", "4"),
        ("=MEDIAN(A1)", "4"),
        ("=MEDIAN(明细!B1)+1", "5"),
        ("=MEDIAN(明细!B1,明细!B2)", "4"),
        ("=MEDIAN(Missing!A1)", "4"),
    ] {
        let mut pkg = median_fixture(expr, cache);
        assert!(edit(&mut pkg,&[json!({"type":"set_cell","sheet":"明细","cell":"C1","value":1})]).is_err(),"{expr}");
        assert!(pkg.changes.is_empty());
    }
}

#[test]
fn median_cache_requires_independent_proof_and_normal_formula() {
    let part = "xl/worksheets/sheet2.xml";
    for (old, new) in [
        ("<v>4</v>", "<v>40</v>"),
        ("<v>4</v>", ""),
        ("<f>", r#"<f t="shared" si="0">"#),
        ("<f>", r#"<f t="array" ref="A1">"#),
    ] {
        let mut pkg = median_fixture(MEDIAN, "4");
        let xml = pkg.xml(part).unwrap().replacen(old, new, 1);
        assert_ne!(xml, pkg.xml(part).unwrap());
        pkg.replace(part, xml).unwrap();
        assert_eq!(
            inspect(&pkg, &Query::default()).unwrap()["editable"],
            false
        );
        assert!(
            crate::verify::validate_edit_candidate(
                &pkg.finish().unwrap(),
                "xlsx"
            )
            .is_err()
        );
    }
}

#[test]
fn even_median_preserves_original_xml_in_a_modified_sheet() {
    let mut pkg = median_fixture("=MEDIAN(明细!A1:A2)", "3");
    let part = "xl/worksheets/sheet2.xml";
    let xml = pkg
        .xml(part)
        .unwrap()
        .replace("<v>5</v>", "<v>4</v>")
        .replace("<v>3</v>", "<v>3.000</v>");
    pkg.replace(part, xml).unwrap();
    let root = crate::office_write::tests::scratch("p2-依赖分析");
    let original = pkg.finish().unwrap();
    let source = root.join("原表.xlsx");
    let copy = root.join("副本.xlsx");
    std::fs::write(&source, &original).unwrap();
    let context = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::CancelToken::new(),
        agent_id: None,
        cwd: Some(root.display().to_string()),
        todos: None,
        submission_id: None,
        session_origin: flowy_agent_core::SessionOrigin::Home,
        output_root: Some(root.clone()),
        artifact_delivery_available: true,
    };
    let inspection = super::super::inspect_file(
        &super::super::InspectArgs {
            path: "原表.xlsx".into(),
            query: Query::default(),
        },
        &context,
    )
    .unwrap();
    assert_eq!(inspection["requires_dependency_check"], true);
    let run = |validate_only, value| {
        super::super::edit_xlsx(
            super::super::EditArgs {
                source_path: "原表.xlsx".into(),
                path: "副本.xlsx".into(),
                revision: inspection["revision"].as_str().unwrap().into(),
                operations: vec![value],
                validate_only,
            },
            &context,
            None,
        )
    };
    assert!(
        run(
            false,
            json!({"type":"clear_cell","sheet":"明细","cell":"A2"})
        )
        .is_err()
    );
    let op = json!({"type":"set_cell","sheet":"Total","cell":"C1","value":7});
    assert_eq!(run(true, op.clone()).unwrap()["status"], "validated");
    assert!(!crate::office_write::tests::path_exists(&copy));
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = crate::office_write::tests::hook(
        events.clone(),
        Some("journal unavailable".into()),
    );
    let failed = super::super::edit_xlsx(
        super::super::EditArgs {
            source_path: "原表.xlsx".into(),
            path: "journal.xlsx".into(),
            revision: inspection["revision"].as_str().unwrap().into(),
            operations: vec![op.clone()],
            validate_only: false,
        },
        &context,
        Some(&hook),
    );
    assert!(matches!(failed, Err(super::Failure::Reconcile("created"))));
    assert_eq!(*events.lock().unwrap(), ["begin", "commit"]);
    assert!(crate::office_write::tests::path_exists(
        &root.join("journal.xlsx")
    ));
    let receipt = run(false, op).unwrap();
    let result = Package::open(&std::fs::read(&copy).unwrap(), "xlsx").unwrap();
    assert!(result.xml(part).unwrap().contains("<v>3.000</v>"));
    assert_eq!(std::fs::read(source).unwrap(), original);
    let report = crate::office_write::tests::verify_generated(
        "副本.xlsx",
        &root,
        receipt["anchors"].as_array().unwrap(),
    );
    assert_eq!(report["ok"], true, "{report}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dependency_budget_counts_blank_coordinates_and_each_range() {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet().set_name("Data").unwrap();
    sheet.write(0, 0, 4).unwrap();
    for col in 1..=5 {
        sheet
            .write_formula(
                0,
                col,
                Formula::new("=MEDIAN(A1:A50000)").set_result("4"),
            )
            .unwrap();
    }
    let pkg = Package::open(&book.save_to_buffer().unwrap(), "xlsx").unwrap();
    let report = inspect(&pkg, &Query::default()).unwrap();
    assert_eq!(report["issues"][0]["code"], "EVALUATION_LIMIT", "{report}");
}

#[test]
fn native_chart_and_style_lifecycle() {
    let mut pkg = fixture();
    let chart = json!({"kind":"column","at":"E2","title":"销售","series":[{"name":"价格","categories":"Data!A1:A1","values":"Data!C1:C1"}]});
    edit(&mut pkg,&[
 json!({"type":"set_style","sheet":"Data","range":"B1","style":{"background":"#DDDDDD","color":"#FF0000","border":true,"bold":true,"align":"center","vertical":"center","wrap":true,"num_format":"0.00"}}),
 json!({"type":"set_column_width","sheet":"Data","column":"B","width":26}),
 json!({"type":"set_row_height","sheet":"Data","row":1,"height":24}),
 json!({"type":"set_freeze_panes","sheet":"Data","rows":1,"columns":1}),
 json!({"type":"set_conditional_format","sheet":"Data","rule":{"range":"B1:B2","kind":"cell","operator":">","value":0}}),
 json!({"type":"add_chart","sheet":"Data","chart":chart})
 ]).unwrap();
    let bytes = pkg.finish().unwrap();
    crate::verify::validate_edit_candidate(&bytes, "xlsx").unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    let summary = inspect(&pkg, &Query::default()).unwrap();
    let id = summary["sheets"][0]["charts"][0]["chart_id"]
        .as_str()
        .unwrap();
    edit(
        &mut pkg,
        &[json!({"type":"set_cell","sheet":"Data","cell":"B1","value":9})],
    )
    .unwrap();
    let bytes = pkg.finish().unwrap();
    assert!(pkg.xml("xl/charts/chart1.xml").unwrap().contains(">36<"));
    crate::verify::validate_edit_candidate(&bytes, "xlsx").unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    let mut line = chart;
    line["kind"] = json!("line");
    edit(&mut pkg,&[json!({"type":"update_chart","sheet":"Data","chart_id":id,"chart":line})]).unwrap();
    let bytes = pkg.finish().unwrap();
    crate::verify::validate_edit_candidate(&bytes, "xlsx").unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    edit(
        &mut pkg,
        &[json!({"type":"remove_chart","sheet":"Data","chart_id":id})],
    )
    .unwrap();
    let bytes = pkg.finish().unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    assert!(!pkg.has("xl/charts/chart1.xml"));
    edit(
        &mut pkg,
        &[
            json!({"type":"unmerge_cells","sheet":"Data","range":"B2:C2"}),
            json!({"type":"merge_cells","sheet":"Data","range":"B2:D2"}),
        ],
    )
    .unwrap();
    pkg.finish().unwrap();
}

#[test]
#[ignore = "requires an Excel-generated external.xlsx; run scripts/verify-excel-office.ps1"]
fn roundtrip_external_excel_fixture() {
    let dir = std::env::var_os("FLOWY_EXCEL_TEST_OUTPUT")
        .expect("Excel fixture directory");
    let root = std::path::PathBuf::from(dir);
    let path = root.join("external.xlsx");
    let bytes = std::fs::read(&path).unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    let result = inspect(&pkg, &Query::default()).unwrap();
    assert_eq!(result["sheets"][0]["charts"].as_array().unwrap().len(), 3);
    edit(&mut pkg,&[json!({"type":"set_cell","sheet":"日报","cell":"B2","value":200}),json!({"type":"set_style","sheet":"日报","range":"C2","style":{"bold":true,"color":"#AA5500"}})]).unwrap();
    let out = pkg.finish().unwrap();
    crate::verify::validate_edit_candidate(&out, "xlsx").unwrap();
    std::fs::write(root.join("external-copy.xlsx"), out).unwrap();
    assert_eq!(bytes, std::fs::read(path).unwrap());
}

#[test]
fn weekly_workbook_preserves_unrelated_parts_and_rejects_chart_cache_tampering()
{
    let mut book = Workbook::new();
    let ws = book.add_worksheet();
    ws.set_name("Orders").unwrap();
    ws.write(0, 0, "Item").unwrap();
    ws.write(0, 1, "Qty").unwrap();
    ws.write(1, 0, "SKU01").unwrap();
    ws.write(1, 1, 8).unwrap();
    ws.write(2, 0, "SKU02").unwrap();
    ws.write(2, 1, 3).unwrap();
    ws.add_table(0, 0, 2, 1, &rust_xlsxwriter::Table::new())
        .unwrap();
    book.add_worksheet()
        .set_name("Report")
        .unwrap()
        .write(0, 0, "untouched")
        .unwrap();
    let bytes = book.save_to_buffer().unwrap();
    let mut pkg = Package::open(&bytes, "xlsx").unwrap();
    let original = pkg.part_text("xl/tables/table1.xml").unwrap();
    let source = pkg.part_text("xl/worksheets/sheet1.xml").unwrap();
    let chart = |kind, at| json!({"type":"add_chart","sheet":"Report","chart":{"kind":kind,"at":at,"series":[{"categories":"Orders!A2:A3","values":"Orders!B2:B3"}]}});
    edit(&mut pkg,&[chart("column","D4"),chart("pie","D25"),json!({"sheet":"Report","type":"set_cell","cell":"B2","value":{"duration":"36:20:00"}})]).unwrap();
    let output = pkg.finish().unwrap();
    crate::verify::validate_edit_candidate(&output, "xlsx").unwrap();
    let mut copy = Package::open(&output, "xlsx").unwrap();
    assert_eq!(copy.xml("xl/tables/table1.xml").unwrap(), original);
    assert_eq!(copy.xml("xl/worksheets/sheet1.xml").unwrap(), source);
    let mut blocked = Package::open(&output, "xlsx").unwrap();
    assert!(edit(&mut blocked,&[json!({"type":"set_cell","sheet":"Orders","cell":"B2","value":20})]).is_err());
    let name = "xl/charts/chart1.xml";
    let bad = copy.part_text(name).unwrap().replace(">8<", ">99<");
    copy.update_xlsx(name, bad).unwrap();
    let bad = copy.finish().unwrap();
    assert!(crate::verify::validate_edit_candidate(&bad, "xlsx").is_err());
}

#[test]
fn formualizer_coordinates_stay_inside_excel_limits() {
    use super::parse_cell_coords;
    for (cell, index) in [("A", 0), ("Z", 25), ("AA", 26), ("XFD", 16383)] {
        assert_eq!(
            parse_cell_coords(&format!("${cell}$1048576")),
            Some((index, 1_048_576))
        );
    }
    for cell in [
        "AAAA1", "XFE1", "A0", "A1048577", "中1", "1", "$$A1", "A1$", "A$1$",
    ] {
        assert_eq!(parse_cell_coords(cell), None);
    }
}

#[test]
fn umya_whole_book_roundtrip_exceeds_edit_scope() {
    use umya_spreadsheet::{reader, writer};
    let mut source = fixture();
    edit(&mut source,&[
        json!({"type":"set_freeze_panes","sheet":"Data","rows":1,"columns":1}),
        json!({"type":"set_conditional_format","sheet":"Data","rule":{"range":"B1:B2","kind":"cell","operator":">","value":0}}),
        json!({"type":"add_chart","sheet":"Data","chart":{"kind":"column","at":"E2","series":[{"categories":"Data!A1:A1","values":"Data!C1:C1"}]}})
    ]).unwrap();
    let bytes = source.finish().unwrap();
    let source = Package::open(&bytes, "xlsx").unwrap();
    for modify in [false, true] {
        let mut book =
            reader::xlsx::read_reader(std::io::Cursor::new(&bytes), true)
                .unwrap();
        if modify {
            book.sheet_mut(0)
                .unwrap()
                .cell_mut("A2")
                .set_value_string("edited");
        }
        let mut out = Vec::new();
        writer::xlsx::write_writer(&book, &mut out).unwrap();
        let result = Package::open(&out, "xlsx").unwrap();
        let changed: Vec<_> = source
            .names()
            .filter(|p| source.part_text(p) != result.part_text(p))
            .collect();
        eprintln!("modify={modify}, changed={changed:?}");
        assert!(changed.contains(&"xl/worksheets/sheet2.xml"));
        let summary = inspect(&result, &Query::default()).unwrap();
        assert_eq!(
            cell(&summary, "Data", "A2"),
            if modify { "edited" } else { "shared" }
        );
        assert_eq!(summary["sheets"][0]["charts"].as_array().unwrap().len(), 1);
        let mut local = Package::open(&bytes, "xlsx").unwrap();
        if modify {
            edit(&mut local,&[json!({"type":"set_cell","sheet":"Data","cell":"A2","value":"edited"})]).unwrap();
        }
        let local = Package::open(&local.finish().unwrap(), "xlsx").unwrap();
        for part in source.names().filter(|p| *p != "xl/worksheets/sheet1.xml")
        {
            assert_eq!(source.part_text(part), local.part_text(part), "{part}");
        }
    }
}

#[test]
fn number_formats_reuse_builtin_and_custom_ids() {
    let mut pkg = fixture();
    for code in ["0.00", "0.00%", "#,##0.00", "yyyy-mm-dd", "yyyy-mm-dd"] {
        edit(&mut pkg,&[json!({"type":"set_style","sheet":"Data","range":"B1","style":{"num_format":code}})]).unwrap();
    }
    let styles = pkg.part_text("xl/styles.xml").unwrap();
    let d = super::layout::doc(&styles).unwrap();
    assert_eq!(
        d.descendants().filter(|n| n.has_tag_name("numFmt")).count(),
        1
    );
    let ids: Vec<_> = d
        .descendants()
        .filter(|n| n.has_tag_name("xf"))
        .filter_map(|n| n.attribute("numFmtId"))
        .collect();
    assert!(ids.ends_with(&["2", "10", "4", "164"]));
}

#[test]
fn temporal_ranges_and_appends_share_styles_at_actual_targets() {
    let mut pkg = fixture();
    edit(&mut pkg,&[
        json!({"type":"set_range","sheet":"Data","range":"D2:E2","values":[[{"time":"09:00"},{"date":"2024-02-29"}]]}),
        json!({"type":"append_rows","sheet":"Data","rows":[[{"time":"10:00"},{"date":"2024-03-01"}]]})
    ]).unwrap();
    let (sheets, _) = super::load(&pkg).unwrap();
    let styles = &sheets["Data"].styles;
    assert_eq!(styles[&(2, 3)], styles[&(3, 0)]);
    assert_eq!(styles[&(2, 4)], styles[&(3, 1)]);
    assert_ne!(styles[&(2, 3)], styles[&(2, 4)]);
}

#[test]
fn umya_agrees_with_portable_builtin_formats() {
    for code in [
        "General", "0", "0.00", "#,##0", "#,##0.00", "0%", "0.00%", "0.00E+00",
        "@",
    ] {
        let expected = umya_spreadsheet::NumberingFormat::default()
            .set_format_code(code)
            .number_format_id();
        let mut pkg = fixture();
        edit(&mut pkg,&[json!({"type":"set_style","sheet":"Data","range":"B1","style":{"num_format":code}})]).unwrap();
        let xml = pkg.part_text("xl/styles.xml").unwrap();
        let doc = super::layout::doc(&xml).unwrap();
        let id = doc
            .descendants()
            .filter(|n| n.has_tag_name("xf"))
            .filter_map(|n| n.attribute("numFmtId"))
            .next_back()
            .unwrap();
        assert_eq!(id, expected.to_string(), "{code}");
    }
}

#[test]
fn wrapped_median_protects_inputs_and_rejects_nested_forms() {
    for expr in [
        "=(MEDIAN('明细'!B1:B10))",
        "=+MEDIAN('明细'!B1:B10)",
        "=IF(TRUE,MEDIAN('明细'!B1:B10),0)",
        "=ROUND(MEDIAN('明细'!B1:B10),2)",
    ] {
        let mut pkg = median_fixture(expr, "4");
        assert!(edit(&mut pkg, &[json!({"type":"set_cell","sheet":"明细","cell":"A1","value":3})]).is_err(), "{expr}");
        assert!(pkg.changes.is_empty());
    }
}

#[test]
fn median_preserves_tolerable_cache_noise_without_rewriting_it() {
    let mut pkg = median_fixture(MEDIAN, "4");
    let part = "xl/worksheets/sheet2.xml";
    let original = pkg
        .xml(part)
        .unwrap()
        .replace("<v>5</v>", "<v>5.000000000000001</v>");
    assert_ne!(pkg.xml(part).unwrap(), original);
    pkg.replace(part, original.clone()).unwrap();
    edit(
        &mut pkg,
        &[json!({"type":"set_cell","sheet":"明细","cell":"C1","value":9})],
    )
    .unwrap();
    assert_eq!(pkg.xml(part).unwrap(), original);
    crate::verify::validate_edit_candidate(&pkg.finish().unwrap(), "xlsx")
        .unwrap();
}

#[test]
fn sparse_insert_before_replacement_and_recalculated_sibling() {
    for (range, values) in [("B1:C1", json!([[2, 4]])), ("B1", json!([[2]]))] {
        let mut book = Workbook::new();
        let ws = book.add_worksheet().set_name("Data").unwrap();
        ws.write(0, 0, 1).unwrap();
        ws.write_formula(0, 2, Formula::new("=B1*2").set_result("0"))
            .unwrap();
        let mut pkg =
            Package::open(&book.save_to_buffer().unwrap(), "xlsx").unwrap();
        edit(&mut pkg,&[json!({"type":"set_range","sheet":"Data","range":range,"values":values})]).unwrap();
        let bytes = pkg.finish().unwrap();
        crate::verify::validate_edit_candidate(&bytes, "xlsx").unwrap();
        let summary = inspect(&pkg, &Query::default()).unwrap();
        assert_eq!(cell(&summary, "Data", "B1"), 2.0);
        let c = cell(&summary, "Data", "C1");
        assert_eq!(c.get("cached").unwrap_or(&c), 4.0);
    }
}

#[test]
fn invalid_shared_string_is_not_empty_text() {
    for invalid in ["<v>999</v>", "<v>abc</v>", ""] {
        let mut pkg = fixture();
        let part = "xl/worksheets/sheet1.xml";
        let xml = pkg.xml(part).unwrap().replacen("<v>0</v>", invalid, 1);
        pkg.replace(part, xml).unwrap();
        let error = crate::verify::validate_edit_candidate(
            &pkg.finish().unwrap(),
            "xlsx",
        )
        .unwrap_err();
        assert!(error.contains("Data!A1"), "{error}");
    }
}

fn chart_fixture() -> Package {
    let mut pkg = fixture();
    edit(&mut pkg,&[json!({"type":"add_chart","sheet":"Data","chart":{"kind":"column","at":"E2","title":"Title","series":[{"categories":"Data!A1:A1","values":"Data!C1:C1"}]}})]).unwrap();
    Package::open(&pkg.finish().unwrap(), "xlsx").unwrap()
}

#[test]
fn grouped_chart_is_not_an_independent_edit_target() {
    let mut pkg = chart_fixture();
    let part = "xl/drawings/drawing1.xml";
    let xml = pkg
        .xml(part)
        .unwrap()
        .replace("<xdr:graphicFrame ", "<xdr:grpSp><xdr:graphicFrame ")
        .replace(
            "</xdr:graphicFrame>",
            "</xdr:graphicFrame><xdr:sp/></xdr:grpSp>",
        );
    pkg.update_xlsx(part, xml.clone()).unwrap();
    let summary = inspect(&pkg, &Query::default()).unwrap();
    let chart = &summary["sheets"][0]["charts"][0];
    assert_eq!(chart["editable"], false);
    assert!(edit(&mut pkg,&[json!({"type":"remove_chart","sheet":"Data","chart_id":chart["chart_id"]})]).is_err());
    assert_eq!(pkg.xml(part).unwrap(), xml);
}

#[test]
fn linked_chart_title_cache_is_checked_and_refreshed() {
    let mut pkg = chart_fixture();
    let part = "xl/charts/chart1.xml";
    let xml = pkg.xml(part).unwrap();
    let a = xml.find("<c:tx>").unwrap();
    let b = xml.find("</c:tx>").unwrap();
    let mut xml = xml.to_owned();
    xml.replace_range(a..b,r#"<c:tx><c:strRef><c:f>Data!$A$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>stale</c:v></c:pt></c:strCache></c:strRef>"#);
    pkg.update_xlsx(part, xml).unwrap();
    assert!(crate::office_edit::verify_charts(&pkg.finish().unwrap()).is_err());
    edit(&mut pkg,&[json!({"type":"set_cell","sheet":"Data","cell":"A1","value":"new title"})]).unwrap();
    assert!(!pkg.xml(part).unwrap().contains(">stale<"));
    crate::verify::validate_edit_candidate(&pkg.finish().unwrap(), "xlsx")
        .unwrap();
}
