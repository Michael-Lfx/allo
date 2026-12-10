//! Equivalence-class & hostile tests for Plan W1C four-state deterministic engine
//! and OOXML spreadsheet/cross-file assertions.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use flowy_agent_core::{
    CancelToken, ToolCallArgs, ToolExecutionResult, ToolRunContext,
};
use flowy_agent_store::{CheckOutcome, NamedCheckOutcome};
use serde_json::json;

use super::artifact_definition;
use super::four_state_engine::{
    AggregateVerdict, DeterministicCheckStep, EXEMPT_NO_BUSINESS_MUTATIONS,
    PHASE_L1_STRUCTURE, PHASE_L2_DETERMINISTIC, aggregate_outcomes,
    business_mutated_files, run_four_state_pipeline,
};
use super::ooxml_spreadsheet_checks::{
    CrossFileAmountAnchor, check_xlsx_pptx_amount_consistency,
    run_xlsx_four_state_checks,
};
use crate::delivery::DeliveryStore;

fn scratch_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "flowy-w1c-verify-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch dir");
    root
}

fn build_zip_bytes(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in entries {
            zip.start_file(*name, options).expect("start zip entry");
            zip.write_all(body.as_bytes()).expect("write zip entry");
        }
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn build_deck_bytes(
    root: &Path,
    filename: &str,
    slides: &[(&str, &str)],
) -> Vec<u8> {
    let deck_path = root.join(filename);
    let title = slides.first().map_or("Deck", |(t, _)| *t);
    let bodies: Vec<String> =
        slides.iter().map(|(_, body)| (*body).to_owned()).collect();
    crate::pptx::write_deck(&deck_path, title, &bodies)
        .expect("write test deck");
    std::fs::read(&deck_path).expect("read saved deck")
}

fn tool_ctx(cwd: &Path) -> ToolRunContext {
    ToolRunContext {
        cwd: Some(cwd.display().to_string()),
        output_root: None,
        signal: CancelToken::new(),
        agent_id: Some("s-w1c".to_owned()),
        todos: None,
        submission_id: Some("sub-w1c".to_owned()),
        session_origin: flowy_agent_core::SessionOrigin::Home,
        artifact_delivery_available: false,
    }
}

#[test]
fn four_state_lattice_precedence_and_unknown_vs_skipped_distinction() {
    // Empty outcomes fail closed as Unknown (never Pass).
    let empty = aggregate_outcomes(&[]);
    assert_eq!(
        empty,
        AggregateVerdict::Unknown {
            unknown_checks: Vec::new(),
            skipped_checks: Vec::new(),
        }
    );
    assert!(!empty.allows_delivery());

    // Fail > Unknown > Pass.
    let mixed_fail = aggregate_outcomes(&[
        NamedCheckOutcome {
            check_name: "a".to_owned(),
            outcome: CheckOutcome::Pass,
        },
        NamedCheckOutcome {
            check_name: "b".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "missing anchor".to_owned(),
            },
        },
        NamedCheckOutcome {
            check_name: "c".to_owned(),
            outcome: CheckOutcome::Skipped {
                blocked_by: "d".to_owned(),
                phase: "L2".to_owned(),
            },
        },
        NamedCheckOutcome {
            check_name: "d".to_owned(),
            outcome: CheckOutcome::Fail {
                code: "ERR".to_owned(),
                detail: "boom".to_owned(),
            },
        },
    ]);
    assert_eq!(
        mixed_fail,
        AggregateVerdict::Fail {
            failed_checks: vec!["d".to_owned()],
        }
    );
    assert!(!mixed_fail.allows_delivery());

    // Without Fail, Unknown and Skipped stay explicitly distinct and block delivery.
    let unknown_and_skipped = aggregate_outcomes(&[
        NamedCheckOutcome {
            check_name: "a".to_owned(),
            outcome: CheckOutcome::Pass,
        },
        NamedCheckOutcome {
            check_name: "b".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "anchor absent".to_owned(),
            },
        },
        NamedCheckOutcome {
            check_name: "c".to_owned(),
            outcome: CheckOutcome::Skipped {
                blocked_by: "b".to_owned(),
                phase: "L2".to_owned(),
            },
        },
    ]);
    assert_eq!(
        unknown_and_skipped,
        AggregateVerdict::Unknown {
            unknown_checks: vec!["b".to_owned()],
            skipped_checks: vec!["c".to_owned()],
        }
    );
    assert!(!unknown_and_skipped.allows_delivery());
}

#[test]
fn upstream_failure_skips_downstream_with_blocked_by_and_phase_and_zero_runs() {
    let root = scratch_dir("upstream-skip");
    let target = root.join("sheet.xlsx");
    let downstream_calls = Arc::new(AtomicUsize::new(0));
    let downstream_counter = Arc::clone(&downstream_calls);

    let run = run_four_state_pipeline(
        std::slice::from_ref(&target),
        None,
        vec![
            DeterministicCheckStep {
                check_name: "l1_zip_schema".to_owned(),
                phase: PHASE_L1_STRUCTURE.to_owned(),
                depends_on: Vec::new(),
                execute: Box::new(|| CheckOutcome::Fail {
                    code: "CORRUPT_ZIP".to_owned(),
                    detail: "truncated central directory".to_owned(),
                }),
            },
            DeterministicCheckStep {
                check_name: "l2_formula_cache".to_owned(),
                phase: PHASE_L2_DETERMINISTIC.to_owned(),
                depends_on: vec!["l1_zip_schema".to_owned()],
                execute: Box::new(move || {
                    downstream_counter.fetch_add(1, Ordering::SeqCst);
                    CheckOutcome::Pass
                }),
            },
        ],
    );

    assert_eq!(downstream_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        run.outcomes[1],
        NamedCheckOutcome {
            check_name: "l2_formula_cache".to_owned(),
            outcome: CheckOutcome::Skipped {
                blocked_by: "l1_zip_schema".to_owned(),
                phase: PHASE_L2_DETERMINISTIC.to_owned(),
            },
        }
    );
    assert_eq!(
        run.verdict,
        AggregateVerdict::Fail {
            failed_checks: vec!["l1_zip_schema".to_owned()],
        }
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn empty_mutated_files_and_managed_plan_only_writes_are_exempt() {
    let root = scratch_dir("exempt-scope");
    let plan_root = root.join(".flowy").join("plans");
    std::fs::create_dir_all(&plan_root).expect("create plan dir");
    let plan_file = plan_root.join("task-plan.md");
    std::fs::write(&plan_file, "# Plan").expect("write plan");

    let step_runs = Arc::new(AtomicUsize::new(0));
    let counter_empty = Arc::clone(&step_runs);
    let empty_run = run_four_state_pipeline(
        &[],
        Some(&plan_root),
        vec![DeterministicCheckStep {
            check_name: "should_not_run".to_owned(),
            phase: PHASE_L1_STRUCTURE.to_owned(),
            depends_on: Vec::new(),
            execute: Box::new(move || {
                counter_empty.fetch_add(1, Ordering::SeqCst);
                CheckOutcome::Fail {
                    code: "NO".to_owned(),
                    detail: "should never run".to_owned(),
                }
            }),
        }],
    );
    assert_eq!(
        empty_run.verdict,
        AggregateVerdict::Exempt {
            reason: EXEMPT_NO_BUSINESS_MUTATIONS,
        }
    );
    assert!(empty_run.verdict.allows_delivery());
    assert_eq!(step_runs.load(Ordering::SeqCst), 0);

    let counter_plan = Arc::clone(&step_runs);
    let plan_only = run_four_state_pipeline(
        std::slice::from_ref(&plan_file),
        Some(&plan_root),
        vec![DeterministicCheckStep {
            check_name: "should_not_run".to_owned(),
            phase: PHASE_L1_STRUCTURE.to_owned(),
            depends_on: Vec::new(),
            execute: Box::new(move || {
                counter_plan.fetch_add(1, Ordering::SeqCst);
                CheckOutcome::Pass
            }),
        }],
    );
    assert_eq!(
        plan_only.verdict,
        AggregateVerdict::Exempt {
            reason: EXEMPT_NO_BUSINESS_MUTATIONS,
        }
    );
    assert_eq!(step_runs.load(Ordering::SeqCst), 0);

    // Hostile UNC path is never exempted even when plan_root is provided.
    let hostile = PathBuf::from(r"\\attacker\share\plan.md");
    assert_eq!(
        business_mutated_files(
            std::slice::from_ref(&hostile),
            Some(&plan_root)
        ),
        vec![hostile]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn ooxml_catches_text_fake_date_date1904_and_serial_60_while_passing_valid_date()
 {
    let root = scratch_dir("ooxml-dates");
    let store = DeliveryStore::new(root.join("delivery"));
    let tool = artifact_definition(Some(store), None);

    // 1. Text fake-date stored with `t="s"` -> Fail (XLSX_TEXT_FAKE_DATE)
    let fake_date_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Orders" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/sharedStrings.xml",
            "<sst><si><t>Order</t></si><si><t>交付日期</t></si><si><t>ORD-1</t></si><si><t>2026-03-15</t></si></sst>",
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2" t="s"><v>3</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let fake_path = root.join("fake-date.xlsx");
    std::fs::write(&fake_path, &fake_date_bytes).expect("write fake date xlsx");
    let fake_run = run_xlsx_four_state_checks(&fake_path, &fake_date_bytes);
    assert!(matches!(
        &fake_run.outcomes[1].outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
    ));
    let ToolExecutionResult::Success {
        value: fake_val, ..
    } = (tool.execute)(
        ToolCallArgs {
            call_id: "c-fake-date".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: json!({
                "path": "fake-date.xlsx",
                "anchors": [{"anchor": "B2", "value": "2026-03-15"}],
            }),
        },
        tool_ctx(&root),
    )
    .await
    else {
        panic!("expected structured verify report");
    };
    assert_eq!(fake_val["ok"], false);
    assert_eq!(fake_val["four_state_verdict"], "fail");
    assert_eq!(fake_val["four_state_allows_delivery"], false);

    // 2. `date1904="1"` calendar mismatch -> Fail (XLSX_DATE1904_CALENDAR)
    let date1904_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><workbookPr date1904="1"/><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Date</t></is></c></row><row r="2"><c r="A2"><v>44000</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let d1904_run = run_xlsx_four_state_checks(
        &root.join("date1904.xlsx"),
        &date1904_bytes,
    );
    assert!(matches!(
        &d1904_run.outcomes[1].outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_DATE1904_CALENDAR"
    ));

    // 3. `serial == 60` (1900 leap-day bug) -> Fail (XLSX_SERIAL_60_LEAP_BUG)
    let serial60_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>DueDate</t></is></c></row><row r="2"><c r="A2" s="1"><v>60</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let s60_run = run_xlsx_four_state_checks(
        &root.join("serial60.xlsx"),
        &serial60_bytes,
    );
    assert!(matches!(
        &s60_run.outcomes[1].outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_SERIAL_60_LEAP_BUG"
    ));

    // 4. Positive: valid 1900 numeric date serial `46000` with date style passes cleanly.
    let valid_date_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>DueDate</t></is></c></row><row r="2"><c r="A2" s="1"><v>46000</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let valid_run = run_xlsx_four_state_checks(
        &root.join("valid-date.xlsx"),
        &valid_date_bytes,
    );
    assert_eq!(valid_run.verdict, AggregateVerdict::Pass);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ooxml_formula_cents_catches_stale_cache_and_allows_zero_gift_and_negative_refund()
 {
    let root = scratch_dir("ooxml-formula");

    // 1. Positive: 0-yuan gift row + negative refund row + 0.1+0.2 exact cents all PASS.
    let good_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Quote" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData>
                <row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c><c r="C1" t="inlineStr"><is><t>Unit</t></is></c><c r="D1" t="inlineStr"><is><t>Subtotal</t></is></c></row>
                <row r="2"><c r="A2" t="inlineStr"><is><t>Standard</t></is></c><c r="B2"><v>3</v></c><c r="C2"><v>100.00</v></c><c r="D2"><f>B2*C2</f><v>300</v></c></row>
                <row r="3"><c r="A3" t="inlineStr"><is><t>Gift</t></is></c><c r="B3"><v>2</v></c><c r="C3"><v>0</v></c><c r="D3"><f>B3*C3</f><v>0</v></c></row>
                <row r="4"><c r="A4" t="inlineStr"><is><t>Refund</t></is></c><c r="B4"><v>1</v></c><c r="C4"><v>-125.50</v></c><c r="D4"><f>B4*C4</f><v>-125.5</v></c></row>
                <row r="5"><c r="A5" t="inlineStr"><is><t>CentDriftCheck</t></is></c><c r="B5"><v>0.1</v></c><c r="C5"><v>0.2</v></c><c r="D5"><f>B5+C5</f><v>0.30</v></c></row>
                <row r="6"><c r="A6" t="inlineStr"><is><t>GrandTotal</t></is></c><c r="D6"><f>SUM(D2:D5)</f><v>174.80</v></c></row>
            </sheetData></worksheet>"#,
        ),
    ]);
    let good_run =
        run_xlsx_four_state_checks(&root.join("good.xlsx"), &good_bytes);
    assert_eq!(good_run.verdict, AggregateVerdict::Pass);

    // 2. Hostile: edited unit price C2 from 100.00 -> 120.00 without recalculating D2/D6 cache.
    let stale_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Quote" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData>
                <row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c><c r="C1" t="inlineStr"><is><t>Unit</t></is></c><c r="D1" t="inlineStr"><is><t>Subtotal</t></is></c></row>
                <row r="2"><c r="A2" t="inlineStr"><is><t>Standard</t></is></c><c r="B2"><v>3</v></c><c r="C2"><v>120.00</v></c><c r="D2"><f>B2*C2</f><v>300</v></c></row>
                <row r="3"><c r="A3" t="inlineStr"><is><t>Total</t></is></c><c r="D3"><f>SUM(D2:D2)</f><v>300</v></c></row>
            </sheetData></worksheet>"#,
        ),
    ]);
    let stale_run =
        run_xlsx_four_state_checks(&root.join("stale.xlsx"), &stale_bytes);
    assert!(matches!(
        &stale_run.outcomes[2].outcome,
        CheckOutcome::Fail { code, detail }
            if code == "XLSX_FORMULA_CACHE_STALE" && detail.contains("36000") && detail.contains("30000")
    ));

    // 3. Hostile: unsupported function (`VLOOKUP`) returns Unknown, never guessed Pass.
    let unsupported_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Quote" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>VLOOKUP(B1,C1:D2,2,0)</f><v>42</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let unsup_run = run_xlsx_four_state_checks(
        &root.join("vlookup.xlsx"),
        &unsupported_bytes,
    );
    assert!(matches!(
        &unsup_run.outcomes[2].outcome,
        CheckOutcome::Unknown { .. }
    ));
    assert!(!unsup_run.verdict.allows_delivery());

    // 4. Corrupt archive fails L1 and skips both L2 checks with explicit blocked_by + phase.
    let corrupt_run =
        run_xlsx_four_state_checks(&root.join("bad.xlsx"), b"not-a-zip");
    assert!(corrupt_run.outcomes[0].outcome.is_fail());
    for downstream in &corrupt_run.outcomes[1..] {
        assert_eq!(
            downstream.outcome,
            CheckOutcome::Skipped {
                blocked_by: "ooxml_archive_structure".to_owned(),
                phase: PHASE_L2_DETERMINISTIC.to_owned(),
            }
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cross_file_xlsx_pptx_consistency_checks_amount_currency_and_marks_missing_anchor_unknown()
 {
    let root = scratch_dir("cross-file");
    let xlsx_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Summary" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="¥#,##0.00"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="164"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Metric</t></is></c><c r="B1" t="inlineStr"><is><t>Total</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Quote</t></is></c><c r="B2" s="1"><v>350000</v></c></row></sheetData></worksheet>"#,
        ),
    ]);

    // 1. Matching amount & currency (`35万元` == `¥350,000.00`).
    let ok_pptx = build_deck_bytes(
        &root,
        "ok.pptx",
        &[("青禾项目报价", "本次正式总报价为 35 万元（含税）。")],
    );
    let ok_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &ok_pptx,
        &[CrossFileAmountAnchor {
            label: "total_quote".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert_eq!(ok_outcomes[0].outcome, CheckOutcome::Pass);

    // 2. Currency mismatch (`$350,000` USD vs `¥350,000` CNY) -> Fail.
    let usd_pptx = build_deck_bytes(
        &root,
        "usd.pptx",
        &[("Quote", "Total quote: $350,000.00 USD")],
    );
    let curr_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &usd_pptx,
        &[CrossFileAmountAnchor {
            label: "total_quote".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert!(matches!(
        &curr_outcomes[0].outcome,
        CheckOutcome::Fail { code, .. } if code == "CROSS_FILE_CURRENCY_MISMATCH"
    ));

    // 3. Amount mismatch (`32万元` vs `350000`) -> Fail.
    let wrong_amt_pptx = build_deck_bytes(
        &root,
        "wrong-amt.pptx",
        &[("青禾项目报价", "总报价 ¥320,000.00")],
    );
    let amt_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &wrong_amt_pptx,
        &[CrossFileAmountAnchor {
            label: "total_quote".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert!(matches!(
        &amt_outcomes[0].outcome,
        CheckOutcome::Fail { code, .. } if code == "CROSS_FILE_AMOUNT_MISMATCH"
    ));

    // 4. Missing xlsx or pptx anchor -> explicitly Unknown (never guessed Pass!).
    let missing_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &ok_pptx,
        &[
            CrossFileAmountAnchor {
                label: "missing_cell".to_owned(),
                xlsx_anchor: "Summary!Z99".to_owned(),
                pptx_shape: "S0-body".to_owned(),
            },
            CrossFileAmountAnchor {
                label: "missing_shape".to_owned(),
                xlsx_anchor: "Summary!B2".to_owned(),
                pptx_shape: "S9-nonexistent".to_owned(),
            },
        ],
    );
    assert!(matches!(
        &missing_outcomes[0].outcome,
        CheckOutcome::Unknown { .. }
    ));
    assert!(matches!(
        &missing_outcomes[1].outcome,
        CheckOutcome::Unknown { .. }
    ));
    assert!(!aggregate_outcomes(&missing_outcomes).allows_delivery());
    let _ = std::fs::remove_dir_all(&root);
}
