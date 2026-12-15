use super::{
    FormulaCellInput, FormulaCellKind, FormulaSheetInput, Scalar,
    evaluate_checked,
};

fn numeric_results(
    sheets: &[FormulaSheetInput],
) -> Result<Vec<f64>, serde_json::Value> {
    evaluate_checked(sheets).map(|results| {
        results
            .into_iter()
            .map(|(_, _, value)| {
                let Scalar::Number(n) = value else {
                    panic!("expected numeric result, got {value:?}")
                };
                n
            })
            .collect()
    })
}

fn formula_sheet(cells: Vec<FormulaCellInput>) -> Vec<FormulaSheetInput> {
    vec![FormulaSheetInput {
        name: "Sheet1".to_owned(),
        cells,
    }]
}

fn formula(cell: &str, expr: &str) -> FormulaCellInput {
    FormulaCellInput {
        cell_ref: cell.to_owned(),
        kind: FormulaCellKind::Formula(expr.to_owned()),
    }
}

#[test]
fn binary_division_matches_excel_expected_values() {
    let values = numeric_results(&formula_sheet(vec![
        formula("A1", "=1/3*3"),
        formula("A2", "=0.00001*100000"),
        formula("A3", "=ROUND(1.5,0)"),
        formula("A4", "=ROUND(-1.5,0)"),
    ]))
    .expect("formulas");
    assert_eq!(values[0], 1.0);
    assert_eq!(values[1], 1.0);
    assert_eq!(values[2], 2.0);
    assert_eq!(values[3], -2.0);
}

#[test]
fn excel_round_and_logical_references() {
    let results = numeric_results(&formula_sheet(vec![
        FormulaCellInput {
            cell_ref: "A1".into(),
            kind: FormulaCellKind::Bool(true),
        },
        formula("A2", "=2"),
        formula("B1", "=SUM(A1:A2)"),
        formula("B2", "=AVERAGE(A1,A2)"),
        formula("B3", "=A1+A2"),
        formula("B4", "=ROUND(1.005,2)"),
        formula("B5", "=ROUND(-1.005,2)"),
        formula("B6", "=ROUND(1.00499,2)"),
        formula("B7", "=ROUND(-125,-1)"),
    ]))
    .expect("evaluate");
    assert_eq!(results, [2.0, 2.0, 2.0, 3.0, 1.01, -1.01, 1.0, -130.0]);
}

#[test]
fn range_functions_handle_blanks_ties_zero_and_budgets() {
    let literal = |addr: &str, kind| FormulaCellInput {
        cell_ref: addr.into(),
        kind,
    };
    let results = numeric_results(&formula_sheet(vec![
        literal("A1", FormulaCellKind::Number(0.0)),
        literal("A2", FormulaCellKind::Number(4.0)),
        literal("A3", FormulaCellKind::Number(4.0)),
        literal("A5", FormulaCellKind::Bool(false)),
        literal("A6", FormulaCellKind::Text(String::new())),
        formula("B1", "=COUNTIF(A1:A4,0)"),
        formula("B2", "=LARGE(A1:A4,2)"),
        formula("B3", "=SUMIF(A1:A4,7,A1:A4)"),
        formula("B4", "=COUNTA(A1:A6)"),
        formula("B5", "=COUNTIF(A1:A4,A2)"),
    ]))
    .unwrap();
    assert_eq!(results, [1., 4., 0., 5., 2.]);
    let issues = evaluate_checked(&formula_sheet(vec![formula(
        "B1",
        "=COUNTA(A1:A50001)",
    )]))
    .unwrap_err();
    assert_eq!(issues["issues"][0]["code"], "EVALUATION_LIMIT");
    let many = (1..=20)
        .map(|n| formula(&format!("A{n}"), "=UNKNOWN(1)"))
        .collect();
    let issues = evaluate_checked(&formula_sheet(many)).unwrap_err();
    assert_eq!(issues["issues"].as_array().unwrap().len(), 16);
    assert_eq!(issues["truncated"], true);
}

#[test]
fn cumulative_visit_budget_charges_missing_cells() {
    let cells = (1..=5)
        .map(|row| formula(&format!("B{row}"), "=SUM(A1:A50000)"))
        .collect();
    let issues = evaluate_checked(&formula_sheet(cells)).unwrap_err();
    assert_eq!(issues["issues"][0]["code"], "EVALUATION_LIMIT");
}

#[test]
fn text_arithmetic_cycles_and_unknown_functions_are_rejected() {
    let text = numeric_results(&formula_sheet(vec![
        FormulaCellInput {
            cell_ref: "A1".to_owned(),
            kind: FormulaCellKind::Text("note".into()),
        },
        formula("B1", "=A1+1"),
    ]));
    assert!(text.is_err(), "text arithmetic must not become zero");

    let cycle = numeric_results(&formula_sheet(vec![
        formula("A1", "=B1"),
        formula("B1", "=A1"),
    ]));
    assert!(cycle.is_err());

    let unknown =
        numeric_results(&formula_sheet(vec![formula("A1", "=UNKNOWN(1)")]));
    assert!(unknown.is_err());

    let external = numeric_results(&formula_sheet(vec![formula(
        "A1",
        "=[Book.xlsx]Sheet1!A1",
    )]));
    assert!(external.is_err());

    let divided = numeric_results(&formula_sheet(vec![formula("A1", "=1/0")]));
    assert!(divided.is_err());
}

#[test]
fn cross_sheet_sum_skips_text_and_rejects_hidden_subtotal() {
    let values = numeric_results(&[
        FormulaSheetInput {
            name: "Data".to_owned(),
            cells: vec![
                FormulaCellInput {
                    cell_ref: "A1".to_owned(),
                    kind: FormulaCellKind::Number(10.0),
                },
                FormulaCellInput {
                    cell_ref: "A2".to_owned(),
                    kind: FormulaCellKind::Number(0.5),
                },
                FormulaCellInput {
                    cell_ref: "A3".to_owned(),
                    kind: FormulaCellKind::Text("note".into()),
                },
            ],
        },
        FormulaSheetInput {
            name: "Summary".to_owned(),
            cells: vec![formula("B2", "=SUM(Data!A1:A3)")],
        },
    ])
    .expect("cross-sheet sum");
    assert_eq!(values[0], 10.5);

    let hidden = numeric_results(&formula_sheet(vec![formula(
        "A1",
        "=SUBTOTAL(109,A1:A1)",
    )]));
    assert!(hidden.is_err());
}

#[test]
fn formula_cache_noise_never_crosses_a_cent_boundary() {
    use super::precision::{
        fixed_to_cents_i64, formula_values_match, parse_fixed_scaled,
    };
    assert!(formula_values_match(0.1 + 0.2, 0.3));
    assert!(!formula_values_match(1.005, 1.004_999_999_9));
    assert!(!formula_values_match(-1.005, -1.004_999_999_9));
    assert!(!formula_values_match(1_000_000_000.0, 1_000_000_000.01));
    assert!(!formula_values_match(0.0, f64::NAN));
    for (raw, cents) in [("1.005", 101), ("-1.005", -101), ("1.005e3", 100_500)]
    {
        assert_eq!(
            parse_fixed_scaled(raw).and_then(fixed_to_cents_i64),
            Some(cents)
        );
    }
}

#[test]
fn round_precision_requires_bounded_signed_integer_literal() {
    for digits in ["5", "-9", "2.5", "2+3", "A1"] {
        let expr = format!("=ROUND(1.234567,{digits})");
        let input =
            formula_sheet(vec![formula("A1", "=5"), formula("B1", &expr)]);
        assert!(numeric_results(&input).is_err(), "{expr}");
    }
    for digits in ["-8", "0", "4"] {
        let expr = format!("=ROUND(1.234567,{digits})");
        assert!(
            numeric_results(&formula_sheet(vec![formula("A1", &expr)])).is_ok(),
            "{expr}"
        );
    }
}
