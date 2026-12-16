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
        project_session_id: None,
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
            if code == "XLSX_FORMULA_CACHE_STALE" && detail.contains("evaluates to 360") && detail.contains("cached 300")
    ));

    // 3. Hostile: unsupported approximate lookup returns Unknown, never guessed Pass.
    let unsupported_bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Quote" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>VLOOKUP(B1,C1:D2,2,1)</f><v>42</v></c></row></sheetData></worksheet>"#,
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

    // 5. Foreign currency wording containing '元'/'万' ("35 万美元", "350,000 欧元")
    // MUST classify as USD/EUR (never CNY) and fail against ¥350,000!
    let cn_usd_pptx = build_deck_bytes(
        &root,
        "cn-usd.pptx",
        &[("Quote", "本次报价合计 35 万美元")],
    );
    let cn_usd_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &cn_usd_pptx,
        &[CrossFileAmountAnchor {
            label: "usd_wan".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert!(matches!(
        &cn_usd_outcomes[0].outcome,
        CheckOutcome::Fail { code, .. } if code == "CROSS_FILE_CURRENCY_MISMATCH"
    ));

    let cn_eur_pptx = build_deck_bytes(
        &root,
        "cn-eur.pptx",
        &[("Quote", "总价 350,000 欧元")],
    );
    let cn_eur_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &cn_eur_pptx,
        &[CrossFileAmountAnchor {
            label: "eur_cn".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert!(matches!(
        &cn_eur_outcomes[0].outcome,
        CheckOutcome::Fail { code, .. } if code == "CROSS_FILE_CURRENCY_MISMATCH"
    ));

    // 6. Calendar/year prefixes ("2026年Q3营收 ¥350,000", "2026-04-01 报价 ¥350,000")
    // are skipped so the true monetary amount matches cleanly.
    let prefixed_pptx = build_deck_bytes(
        &root,
        "prefixed.pptx",
        &[("2026年Q3汇报", "2026年Q3营收 ¥350,000")],
    );
    let prefixed_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &prefixed_pptx,
        &[CrossFileAmountAnchor {
            label: "prefixed_cny".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert_eq!(prefixed_outcomes[0].outcome, CheckOutcome::Pass);

    let iso_prefixed_pptx = build_deck_bytes(
        &root,
        "iso-prefixed.pptx",
        &[("报价", "2026-04-01 正式报价 ¥350,000")],
    );
    let iso_outcomes = check_xlsx_pptx_amount_consistency(
        &xlsx_bytes,
        &iso_prefixed_pptx,
        &[CrossFileAmountAnchor {
            label: "iso_prefixed".to_owned(),
            xlsx_anchor: "Summary!B2".to_owned(),
            pptx_shape: "S0-body".to_owned(),
        }],
    );
    assert_eq!(iso_outcomes[0].outcome, CheckOutcome::Pass);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hostile_formula_edge_cases_rounding_depth_caps_exponents_and_shared_formulas()
 {
    let root = scratch_dir("hostile-formulas");

    // 1. IEEE division: -15/2999 stays about -0.005001667. A 4-decimal
    // cache of -0.01 is stale and must fail.
    let neg_div_ok = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>-15/2999</f><v>-0.005001667222407469</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let neg_div_ok_run =
        run_xlsx_four_state_checks(&root.join("neg-div-ok.xlsx"), &neg_div_ok);
    assert_eq!(neg_div_ok_run.verdict, AggregateVerdict::Pass);

    let neg_div_stale = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>-15/2999</f><v>0</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let neg_div_stale_run = run_xlsx_four_state_checks(
        &root.join("neg-div-stale.xlsx"),
        &neg_div_stale,
    );
    assert!(matches!(
        neg_div_stale_run.verdict,
        AggregateVerdict::Fail { .. }
    ));

    let large_stale = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>1000000000</f><v>1000000000.01</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let checked = run_xlsx_four_state_checks(
        &root.join("large-stale.xlsx"),
        &large_stale,
    );
    assert!(matches!(&checked.outcomes[2].outcome,
        CheckOutcome::Fail {code, ..} if code == "XLSX_FORMULA_CACHE_STALE"));

    // 2. Deeply nested parens, unary minuses, and extreme negative exponent (no stack overflow / panic).
    let deep_parens = format!("{}1{}", "(".repeat(96), ")".repeat(96));
    let deep_unary = format!("{}1", "-".repeat(96));
    for (tag, formula) in [
        ("parens", deep_parens.as_str()),
        ("unary", deep_unary.as_str()),
        ("extreme-exp", "1e-2147483648"),
        ("round-range", "ROUND(12.345, 9)"),
        ("subtotal-109", "SUBTOTAL(109, B1:B2)"),
    ] {
        let sheet = format!(
            r#"<worksheet><sheetData><row r="1"><c r="B1"><v>10</v></c><c r="A1"><f>{formula}</f><v>1</v></c></row></sheetData></worksheet>"#
        );
        let bytes = build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
            ),
            ("xl/worksheets/sheet1.xml", &sheet),
        ]);
        let run = run_xlsx_four_state_checks(
            &root.join(format!("{tag}.xlsx")),
            &bytes,
        );
        assert!(
            matches!(run.verdict, AggregateVerdict::Unknown { .. }),
            "expected Unknown for hostile formula '{tag}', got {:?}",
            run.verdict
        );
    }

    // 3. Empty shared formula follower `<f t="shared" si="0"/>` MUST emit Unknown, never Pass!
    let shared_f = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f t="shared" si="0"/><v>999</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let shared_run =
        run_xlsx_four_state_checks(&root.join("shared.xlsx"), &shared_f);
    assert!(matches!(
        shared_run.verdict,
        AggregateVerdict::Unknown { .. }
    ));

    // Excel excludes nested subtotals. Counting A2 twice would yield a stale cache of 20.
    for (cached, valid) in [(10, true), (20, false)] {
        let xml = format!(
            r#"<worksheet><sheetData><row r="1"><c r="A1"><v>10</v></c></row><row r="2"><c r="A2"><f>SUBTOTAL(9,A1:A1)</f><v>10</v></c></row><row r="3"><c r="A3"><f>SUBTOTAL(9,A1:A2)</f><v>{cached}</v></c></row></sheetData></worksheet>"#
        );
        let bytes = build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
            ),
            ("xl/worksheets/sheet1.xml", &xml),
        ]);
        let run =
            run_xlsx_four_state_checks(&root.join("nested-sub.xlsx"), &bytes);
        if valid {
            assert_eq!(run.verdict, AggregateVerdict::Pass);
        } else {
            assert!(
                matches!(&run.outcomes[2].outcome, CheckOutcome::Fail {code, ..} if code == "XLSX_FORMULA_CACHE_STALE")
            );
        }
    }

    let bad_num_ref = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><v>not-a-number</v></c><c r="B1"><f>A1+1</f><v>1</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let bad_num_run =
        run_xlsx_four_state_checks(&root.join("bad-num.xlsx"), &bad_num_ref);
    assert!(matches!(
        bad_num_run.verdict,
        AggregateVerdict::Unknown { .. }
    ));

    // 5. Malformed styles.xml and sharedStrings.xml fail closed (L1 Fail + L2 Skipped).
    for (bad_entry, bad_xml) in [
        ("xl/styles.xml", "<styleSheet><broken"),
        ("xl/sharedStrings.xml", "<sst><si><t>broken"),
    ] {
        let bytes = build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
            ),
            (bad_entry, bad_xml),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        let run =
            run_xlsx_four_state_checks(&root.join("malformed.xlsx"), &bytes);
        assert!(matches!(run.verdict, AggregateVerdict::Fail { .. }));
        assert!(matches!(
            &run.outcomes[1].outcome,
            CheckOutcome::Skipped { blocked_by, .. } if blocked_by == "ooxml_archive_structure"
        ));
    }

    // 6. Row 1 text fake-date and Row 1 date-styled serial 60 are caught (while normal Row 1 header still passes).
    let row1_fake_date = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>2026-04-01</t></is></c></row></sheetData></worksheet>"#,
        ),
    ]);
    let row1_run = run_xlsx_four_state_checks(
        &root.join("row1-date.xlsx"),
        &row1_fake_date,
    );
    assert!(matches!(
        &row1_run.outcomes[1].outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
    ));

    // 7. Excessive ZIP entry count (> 4096) fails closed at L1.
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for idx in 0..4_097 {
            let name = format!("dummy/{idx}.txt");
            zip.start_file(&name, opts).expect("start dummy entry");
            zip.write_all(b"x").expect("write dummy entry");
        }
        zip.finish().expect("finish huge zip");
    }
    let huge_run = run_xlsx_four_state_checks(
        &root.join("huge.xlsx"),
        &cursor.into_inner(),
    );
    assert!(matches!(huge_run.verdict, AggregateVerdict::Fail { .. }));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_exemption_rejects_parent_dir_nonexistent_and_junction_or_symlink() {
    let root = scratch_dir("scope-hardening");
    let plan_root = root.join(".flowy").join("plans");
    let outside_dir = root.join("outside");
    std::fs::create_dir_all(&plan_root).expect("plan dir");
    std::fs::create_dir_all(&outside_dir).expect("outside dir");
    std::fs::write(outside_dir.join("secret.xlsx"), b"data")
        .expect("write outside");

    // 1. Non-existent path containing `..` MUST NOT be lexically folded into plan_root!
    let dotdot_nonexistent =
        plan_root.join("nonexistent-sub").join("..").join("plan.md");
    let filtered = business_mutated_files(
        std::slice::from_ref(&dotdot_nonexistent),
        Some(&plan_root),
    );
    assert_eq!(filtered, vec![dotdot_nonexistent]);

    // 2. Windows NTFS junction (or Unix symlink) inside plan_root pointing outside
    // MUST NEVER be exempted!
    let link_dir = plan_root.join("escape-link");
    #[cfg(windows)]
    let link_created = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .creation_flags(0x0800_0000)
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&outside_dir)
            .output()
            .is_ok_and(|out| out.status.success())
    };
    #[cfg(unix)]
    let link_created =
        std::os::unix::fs::symlink(&outside_dir, &link_dir).is_ok();
    if link_created {
        let escaped_file = link_dir.join("secret.xlsx");
        let filtered_link = business_mutated_files(
            std::slice::from_ref(&escaped_file),
            Some(&plan_root),
        );
        assert_eq!(
            filtered_link,
            vec![escaped_file],
            "junction/symlink inside plan_root must never be exempted"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn xlsx_typed_formula_caches_and_cycles_block_incorrect_delivery() {
    let root = scratch_dir("typed-caches");
    let check = |cell: &str| {
        let xml = format!(
            r#"<worksheet><sheetData><row r="2">{cell}</row></sheetData></worksheet>"#
        );
        let bytes = build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="S" sheetId="1"/></sheets></workbook>"#,
            ),
            ("xl/worksheets/sheet1.xml", &xml),
        ]);
        run_xlsx_four_state_checks(&root.join("typed.xlsx"), &bytes)
    };
    let empty = check(r#"<c r="B2" t="str"><f>IF(1=1,"","x")</f><v/></c>"#);
    assert_eq!(empty.verdict, AggregateVerdict::Pass);
    let missing = check(r#"<c r="B2" t="str"><f>IF(1=1,"","x")</f></c>"#);
    assert!(matches!(missing.verdict, AggregateVerdict::Unknown { .. }));
    for (cell, expected) in [
        (
            r#"<c r="B2"><f>VLOOKUP(A2,A1:B2,2,0)</f><v>42</v></c>"#,
            "XLSX_FORMULA_CYCLE",
        ),
        (
            r#"<c r="B2" t="e"><f>1/0</f><v>#DIV/0!</v></c>"#,
            "XLSX_FORMULA_ERROR",
        ),
        (
            r#"<c r="B2"><f>1=1</f><v>1</v></c>"#,
            "XLSX_FORMULA_CACHE_STALE",
        ),
        (
            r#"<c r="B2" t="str"><f>IF(1=1,"001","002")</f><v>1</v></c>"#,
            "XLSX_FORMULA_CACHE_STALE",
        ),
    ] {
        let run = check(cell);
        assert!(!run.verdict.allows_delivery());
        assert!(
            matches!(&run.outcomes[2].outcome, CheckOutcome::Fail{code,..} if code == expected),
            "{cell}: {:?}",
            run.outcomes
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn verify_artifact_propagates_four_state_unknown_and_exposes_cross_file_schema()
 {
    let root = scratch_dir("verify-artifact-unknown");
    let xlsx_path = root.join("vlookup.xlsx");
    let bytes = build_zip_bytes(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Val</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Row1</t></is></c><c r="B2"><f>VLOOKUP(A2,C1:D2,2,1)</f><v>42</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    std::fs::write(&xlsx_path, bytes).expect("write vlookup.xlsx");

    let tool = super::artifact_definition(None, None);
    // Schema includes optional cross_file_pptx and cross_file_anchors.
    let props = &tool.parameters["properties"];
    assert!(props.get("cross_file_pptx").is_some());
    assert!(props.get("cross_file_anchors").is_some());

    let ctx = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::CancelToken::new(),
        agent_id: Some("s-verify-4state".to_owned()),
        cwd: Some(root.display().to_string()),
        todos: None,
        submission_id: Some("sub-verify-4state".to_owned()),
        session_origin: flowy_agent_core::SessionOrigin::Home,
        output_root: Some(root.clone()),
        artifact_delivery_available: true,
    };
    let flowy_agent_core::ToolExecutionResult::Success { value, .. } = (tool
        .execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-vlookup".to_owned(),
            name: "verify_artifact".to_owned(),
            arguments: serde_json::json!({
                "path": "vlookup.xlsx",
                "anchors": [{"anchor": "B2", "value": "42"}],
            }),
        },
        ctx,
    )
    .await
    else {
        panic!("expected structured verify_artifact report");
    };
    assert_eq!(value["ok"], false, "got {value}");
    assert_ne!(value["next_action"], "publish", "got {value}");
    assert_eq!(value["four_state_verdict"], "unknown", "got {value}");
    assert_eq!(value["four_state_allows_delivery"], false, "got {value}");
    assert!(
        value["four_state_outcomes"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty())
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn verify_xlsx_unknown_formula_blocks_ok_publish_and_delivery_store_check()
 {
    let root = scratch_dir("xlsx-unknown-fail-closed");
    let store = DeliveryStore::new(root.join("delivery"));
    let tool = artifact_definition(Some(store.clone()), None);

    let cases = [
        (
            "missing-cache.xlsx",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><v>10</v></c></row><row r="2"><c r="A2"><v>20</v></c></row><row r="3"><c r="A3"><f>SUM(A1:A2)</f></c></row></sheetData></worksheet>"#,
            vec![json!({"anchor": "A1", "value": "10"})],
        ),
        (
            "shared-formula.xlsx",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><v>10</v></c></row><row r="2"><c r="A2"><v>20</v></c></row><row r="3"><c r="A3"><f t="shared" si="0"/><v>30</v></c></row></sheetData></worksheet>"#,
            vec![json!({"anchor": "A3", "value": "30"})],
        ),
    ];

    for (filename, sheet_xml, anchors) in cases {
        let bytes = build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
            ),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ]);
        let xlsx_path = root.join(filename);
        std::fs::write(&xlsx_path, &bytes).expect("write test xlsx");

        let ToolExecutionResult::Success { value, .. } = (tool.execute)(
            ToolCallArgs {
                call_id: format!("c-{filename}"),
                name: "verify_artifact".to_owned(),
                arguments: json!({
                    "path": filename,
                    "anchors": anchors,
                }),
            },
            tool_ctx(&root),
        )
        .await
        else {
            panic!("expected structured verify_artifact report for {filename}");
        };

        assert_eq!(
            value["ok"], false,
            "{filename} Unknown outcome must not degrade to ok=true: {value}"
        );
        assert_ne!(
            value["next_action"], "publish",
            "{filename} Unknown outcome must not return publish: {value}"
        );
        assert_eq!(
            value["four_state_verdict"], "unknown",
            "{filename} verdict should remain unknown: {value}"
        );
        assert_eq!(
            value["four_state_allows_delivery"], false,
            "{filename} must disallow delivery: {value}"
        );
        let outcomes = value["four_state_outcomes"]
            .as_array()
            .expect("four_state_outcomes array");
        assert!(
            !outcomes.iter().any(|item| {
                item["check_name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("STRUCTURE:UNKNOWN:"))
            }),
            "{filename} four_state_outcomes must not duplicate mirrored legacy entries: {outcomes:?}"
        );
        assert_eq!(
            store.check(&xlsx_path).expect("delivery check"),
            Some(crate::delivery::BlockReason::VerificationFailed),
            "DeliveryStore::check must block delivery for {filename}"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

fn build_date_check_xlsx(
    header: &str,
    row2_xml: &str,
    row3_xml: Option<&str>,
    shared_strings: &[&str],
) -> Vec<u8> {
    let row3 = row3_xml
        .map_or_else(String::new, |xml| format!(r#"<row r="3">{xml}</row>"#));
    let sheet_xml = format!(
        r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{header}</t></is></c></row><row r="2">{row2_xml}</row>{row3}</sheetData></worksheet>"#
    );
    let sst_xml = (!shared_strings.is_empty()).then(|| {
        let mut xml = String::from("<sst>");
        for text in shared_strings {
            xml.push_str("<si><t>");
            xml.push_str(text);
            xml.push_str("</t></si>");
        }
        xml.push_str("</sst>");
        xml
    });
    let mut entries: Vec<(&str, &str)> = vec![
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
        ),
        ("xl/worksheets/sheet1.xml", &sheet_xml),
    ];
    if let Some(sst) = sst_xml.as_deref() {
        entries.push(("xl/sharedStrings.xml", sst));
    }
    build_zip_bytes(&entries)
}

#[test]
fn xlsx_non_date_headers_with_date_substring_or_cn_duration_do_not_false_positive()
 {
    let cases = [
        ("Candidate", "Alice"),
        ("Status Update", "In Progress"),
        ("Update", "Done"),
        ("Mandate", "Required"),
        ("Validated", "Yes"),
        ("Outdated", "No"),
        ("处理时间", "2小时"),
        ("耗时时间", "30分钟"),
        ("用时时间", "15分钟"),
        ("响应时间", "120ms"),
        ("等待时间", "5秒"),
        ("持续时间", "1天"),
        ("运行时间", "3小时"),
    ];

    for (header, value) in cases {
        let shared_bytes = build_date_check_xlsx(
            header,
            r#"<c r="A2" t="s"><v>0</v></c>"#,
            None,
            &[value],
        );
        let shared_run = run_xlsx_four_state_checks(
            Path::new("non-date-shared.xlsx"),
            &shared_bytes,
        );
        assert_eq!(
            shared_run.outcomes[1].check_name, "xlsx_calendar_and_dates",
            "header={header}, value={value}"
        );
        assert_eq!(
            shared_run.outcomes[1].outcome,
            CheckOutcome::Pass,
            "shared string false positive for header={header}, value={value}"
        );
        assert_eq!(shared_run.verdict, AggregateVerdict::Pass);

        let inline_cell =
            format!(r#"<c r="A2" t="inlineStr"><is><t>{value}</t></is></c>"#);
        let inline_bytes =
            build_date_check_xlsx(header, &inline_cell, None, &[]);
        let inline_run = run_xlsx_four_state_checks(
            Path::new("non-date-inline.xlsx"),
            &inline_bytes,
        );
        assert_eq!(
            inline_run.outcomes[1].outcome,
            CheckOutcome::Pass,
            "inline string false positive for header={header}, value={value}"
        );
    }

    // Numeric `60` in a Chinese duration header (e.g. 60 minutes) must not
    // false-trigger the 1900 Excel leap-day serial-60 check.
    let duration_num_bytes = build_date_check_xlsx(
        "处理时间",
        r#"<c r="A2"><v>60</v></c>"#,
        None,
        &[],
    );
    let duration_num_run = run_xlsx_four_state_checks(
        Path::new("duration-60.xlsx"),
        &duration_num_bytes,
    );
    assert_eq!(duration_num_run.verdict, AggregateVerdict::Pass);
}

#[test]
fn xlsx_date_column_allows_summary_footer_and_placeholder_labels() {
    let en_labels = [
        "Total",
        "Subtotal",
        "Grand Total",
        "Summary",
        "Average",
        "Total:",
        "TBD",
        "N/A",
        "NA",
        "None",
        "-",
        "--",
        "—",
    ];
    for label in en_labels {
        for cell_xml in [
            r#"<c r="A3" t="s"><v>0</v></c>"#,
            r#"<c r="A3" s="1" t="s"><v>0</v></c>"#,
        ] {
            let bytes = build_date_check_xlsx(
                "Date",
                r#"<c r="A2" s="1"><v>46023</v></c>"#,
                Some(cell_xml),
                &[label],
            );
            let run = run_xlsx_four_state_checks(
                Path::new("date-summary-en.xlsx"),
                &bytes,
            );
            assert_eq!(
                run.outcomes[1].outcome,
                CheckOutcome::Pass,
                "unexpected failure for Date summary/placeholder label={label} cell={cell_xml}"
            );
            assert_eq!(run.verdict, AggregateVerdict::Pass);
        }
    }

    let cn_labels = [
        "合计",
        "总计",
        "小计",
        "汇总",
        "平均",
        "合计：",
        "待定",
        "无",
        "暂无",
    ];
    for label in cn_labels {
        let cell_xml =
            format!(r#"<c r="A3" t="inlineStr"><is><t>{label}</t></is></c>"#);
        let bytes = build_date_check_xlsx(
            "日期",
            r#"<c r="A2" s="1"><v>46023</v></c>"#,
            Some(&cell_xml),
            &[],
        );
        let run = run_xlsx_four_state_checks(
            Path::new("date-summary-cn.xlsx"),
            &bytes,
        );
        assert_eq!(
            run.outcomes[1].outcome,
            CheckOutcome::Pass,
            "unexpected failure for 日期 summary/placeholder label={label}"
        );
        assert_eq!(run.verdict, AggregateVerdict::Pass);
    }
}

#[test]
fn xlsx_genuine_date_columns_and_date_literals_still_reject_text_fake_dates() {
    let date_col_cases = [
        ("Date", "2026-01-15"),
        ("Start Date", "Jan 15, 2026"),
        ("due_date", "01/15/2026"),
        ("OrderDate", "15-Jan-26"),
        ("PODate", "2026-01-15 10:30"),
        ("DateUTC", "Jan 15, 2026"),
        ("StartDateTime", "Jan 15, 2026"),
        ("交付日", "2026年1月15日"),
        ("创建日期", "2026年1月15日"),
        ("截止时间", "2026/1/5"),
        ("创建时间", "2026-01-15 09:00"),
        ("更新时间", "2026-01-15"),
        ("Date", "next Tuesday"),
        ("Date", "TBD 2026-01-01"),
        ("Date", "Total 2026-01-15"),
        ("Date", "March 2026"),
        ("Date", "2026Q1"),
        ("Date", "1/15/26"),
    ];

    for (header, fake_text) in date_col_cases {
        let shared_bytes = build_date_check_xlsx(
            header,
            r#"<c r="A2" t="s"><v>0</v></c>"#,
            None,
            &[fake_text],
        );
        let shared_run = run_xlsx_four_state_checks(
            Path::new("fake-date-shared.xlsx"),
            &shared_bytes,
        );
        assert!(
            matches!(
                &shared_run.outcomes[1].outcome,
                CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
            ),
            "expected XLSX_TEXT_FAKE_DATE for header={header}, text={fake_text}, got {:?}",
            shared_run.outcomes[1].outcome
        );

        let str_cell = format!(r#"<c r="A2" t="str"><v>{fake_text}</v></c>"#);
        let str_bytes = build_date_check_xlsx(header, &str_cell, None, &[]);
        let str_run = run_xlsx_four_state_checks(
            Path::new("fake-date-str.xlsx"),
            &str_bytes,
        );
        assert!(
            matches!(
                &str_run.outcomes[1].outcome,
                CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
            ),
            "expected XLSX_TEXT_FAKE_DATE (t=str) for header={header}, text={fake_text}, got {:?}",
            str_run.outcomes[1].outcome
        );
    }

    // Non-date headers still reject explicit date literals via `looks_like_date_literal`.
    for (header, literal) in [
        ("Notes", "2026-01-15"),
        ("Notes", "2026/1/5"),
        ("Notes", "2026年1月15日"),
        ("Candidate", "2026-01-15"),
        ("处理时间", "2026-01-15"),
    ] {
        let bytes = build_date_check_xlsx(
            header,
            r#"<c r="A2" t="s"><v>0</v></c>"#,
            None,
            &[literal],
        );
        let run = run_xlsx_four_state_checks(
            Path::new("literal-non-date-col.xlsx"),
            &bytes,
        );
        assert!(
            matches!(
                &run.outcomes[1].outcome,
                CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
            ),
            "expected XLSX_TEXT_FAKE_DATE for non-date header={header}, literal={literal}, got {:?}",
            run.outcomes[1].outcome
        );
    }

    // Non-date header with an explicit date number-format style still rejects fake-date text.
    let styled_bytes = build_date_check_xlsx(
        "Notes",
        r#"<c r="A2" s="1" t="s"><v>0</v></c>"#,
        None,
        &["Jan 15, 2026"],
    );
    let styled_run = run_xlsx_four_state_checks(
        Path::new("styled-non-date-col.xlsx"),
        &styled_bytes,
    );
    assert!(matches!(
        &styled_run.outcomes[1].outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
    ));
}

#[test]
fn xlsx_readback_preserves_sparse_order_and_rejects_duplicate_addresses() {
    use super::ooxml_spreadsheet_checks::parse_spreadsheet_model;
    let workbook = |cells: &str| {
        build_zip_bytes(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Data"/></sheets></workbook>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                &format!(
                    r#"<worksheet><sheetData><row r="8">{cells}</row></sheetData></worksheet>"#
                ),
            ),
        ])
    };
    let bytes = workbook(
        r#"<c r="C8"><v>12</v></c><c t="inlineStr"><is><r><t>AB</t></r><r><t>C</t></r></is></c>"#,
    );
    let model = parse_spreadsheet_model(&bytes).unwrap();
    let row = model.rows().next().unwrap();
    assert_eq!(row[1].cell_ref, "D8");
    assert_eq!(row[1].anchor_value(), "ABC");
    let bytes = workbook(r#"<c r="C8"><v>12</v></c><c r="c8"><v>99</v></c>"#);
    assert!(
        parse_spreadsheet_model(&bytes)
            .unwrap_err()
            .contains("duplicate cell")
    );
    assert!(matches!(
        run_xlsx_four_state_checks(Path::new("duplicate.xlsx"), &bytes).verdict,
        AggregateVerdict::Fail { .. }
    ));
}
