//! 公式缓存按 Excel 的 IEEE `f64` 重算。跨文件金额比对仍用整数分。

use std::collections::{HashMap, HashSet};

use flowy_agent_store::CheckOutcome;

use super::super::ooxml::is_excel_error_literal;
use super::formula_expr_parser::eval_formula_expr;
use super::{CellFormula, CellRecord, SpreadsheetModel};

/// Internal fixed-point scale (`10^4`) preserving 4 fractional digits before
/// exact half-away-from-zero conversion into integer cents (`i64`).
pub(super) const FIXED_SCALE: i128 = 10_000;
const MAX_FORMULA_CELLS: usize = 50_000;
// Charge all references, including cache hits and empty cells, across the workbook.
const MAX_CELL_VISITS: usize = 1_000_000;
pub(super) const MAX_EVAL_DEPTH: usize = 64;

/// Parses a decimal string (optional sign and `e`/`E` exponent) into exact
/// fixed-point `i128` scaled by `10^4` without `f64` rounding drift.
pub(super) fn parse_fixed_scaled(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (mantissa, exp) = if let Some((m, e)) = rest.split_once(['e', 'E']) {
        (m, e.parse::<i32>().ok()?)
    } else {
        (rest, 0)
    };
    let (int_part, frac_part) =
        mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{int_part}{frac_part}");
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some(0);
    }
    let scale_digits = i32::try_from(FIXED_SCALE.ilog10()).ok()?;
    let shift = scale_digits
        .checked_add(exp)?
        .checked_sub(i32::try_from(frac_part.len()).ok()?)?;
    let val = trimmed.parse::<i128>().ok()?;
    let scaled = if shift >= 0 {
        val.checked_mul(10_i128.checked_pow(u32::try_from(shift).ok()?)?)?
    } else {
        let denom = 10_i128.checked_pow(shift.unsigned_abs())?;
        val.checked_add(denom / 2)? / denom
    };
    Some(if neg { scaled.checked_neg()? } else { scaled })
}

/// Converts a `10^4`-scaled value into exact integer cents (`i64`).
pub(super) fn fixed_to_cents_i64(scaled: i128) -> Option<i64> {
    let divisor = FIXED_SCALE / 100;
    let half = divisor / 2;
    let adjusted = if scaled >= 0 {
        scaled.checked_add(half)?
    } else {
        scaled.checked_sub(half)?
    };
    i64::try_from(adjusted / divisor).ok()
}

pub fn format_excel_number(value: f64) -> String {
    if !value.is_finite() || value == 0.0 {
        return "0".to_owned();
    }
    format!("{value}")
}

fn parse_cache_f64(raw: &str) -> Option<f64> {
    let value = raw.trim().parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn formula_values_match(computed: f64, cached: f64) -> bool {
    if computed == cached {
        return true;
    }
    // Tolerate binary noise, never a difference of one cent at large magnitudes.
    let scale = computed.abs().max(cached.abs());
    (computed - cached).abs() <= (8.0 * f64::EPSILON * scale).clamp(1e-9, 1e-4)
        && super::formula_expr_parser::excel_round(computed, 2)
            == super::formula_expr_parser::excel_round(cached, 2)
}

pub(super) fn parse_cell_coords(raw: &str) -> Option<(usize, u32)> {
    let cleaned = raw.replace('$', "");
    let split = cleaned.bytes().take_while(u8::is_ascii_alphabetic).count();
    if split == 0 || split == cleaned.len() {
        return None;
    }
    let mut col = 0_usize;
    for byte in cleaned[..split].bytes() {
        col = col
            .checked_mul(26)?
            .checked_add(usize::from(byte.to_ascii_uppercase() - b'A') + 1)?;
    }
    let row = cleaned[split..].parse::<u32>().ok()?;
    ((1..=1_048_576).contains(&row) && col <= 16_384)
        .then_some((col.checked_sub(1)?, row))
}

pub(super) fn split_sheet_ref<'a>(
    default_sheet: &str,
    token: &'a str,
) -> (String, &'a str) {
    if let Some((sheet_raw, cell_part)) = token.split_once('!') {
        (
            sheet_raw.trim().trim_matches('\'').to_ascii_lowercase(),
            cell_part.trim(),
        )
    } else {
        (default_sheet.to_owned(), token.trim())
    }
}

#[derive(Clone, Debug)]
pub(super) enum EvalOutcome {
    Value(f64),
    Empty,
    Text,
    ErrorCell(String),
    Unsupported(String),
    Cycle(String),
}

pub(super) struct FormulaEvaluator<'model> {
    model: &'model SpreadsheetModel,
    memo: HashMap<(String, String), EvalOutcome>,
    visiting: HashSet<(String, String)>,
    pub(super) depth: usize,
    remaining_visits: usize,
}

impl<'model> FormulaEvaluator<'model> {
    fn new(model: &'model SpreadsheetModel) -> Self {
        Self {
            model,
            memo: HashMap::new(),
            visiting: HashSet::new(),
            depth: 0,
            remaining_visits: MAX_CELL_VISITS,
        }
    }

    pub(super) fn aggregate_cell(
        &mut self,
        sheet: &str,
        cell_ref: &str,
        subtotal: bool,
    ) -> EvalOutcome {
        let value = self.eval_cell(sheet, cell_ref);
        if !matches!(value, EvalOutcome::Value(_)) {
            return value;
        }
        if let Some(cell) = self
            .model
            .cells
            .get(&(sheet.to_owned(), cell_ref.to_ascii_uppercase()))
        {
            if subtotal
                && matches!(&cell.formula, CellFormula::Inline(expr) if expr.to_ascii_uppercase().contains("SUBTOTAL"))
            {
                return EvalOutcome::Unsupported(format!(
                    "nested SUBTOTAL reference at {sheet}!{cell_ref}"
                ));
            }
            // Numeric aggregates skip logical references, unlike arithmetic.
            if cell.cell_type.as_deref() == Some("b") {
                return EvalOutcome::Empty;
            }
        }
        value
    }

    pub(super) fn eval_cell(
        &mut self,
        sheet_lower: &str,
        cell_ref: &str,
    ) -> EvalOutcome {
        if self.remaining_visits == 0 {
            return EvalOutcome::Unsupported(
                "workbook formula visit budget exceeded".to_owned(),
            );
        }
        self.remaining_visits -= 1;
        let key = (sheet_lower.to_owned(), cell_ref.to_ascii_uppercase());
        if let Some(cached) = self.memo.get(&key) {
            return cached.clone();
        }
        if self.depth >= MAX_EVAL_DEPTH {
            return EvalOutcome::Unsupported(format!(
                "formula evaluation depth exceeds limit ({MAX_EVAL_DEPTH})"
            ));
        }
        let Some(cell) = self.model.cells.get(&key) else {
            return if self
                .model
                .sheets_order
                .iter()
                .any(|name| name.eq_ignore_ascii_case(sheet_lower))
            {
                EvalOutcome::Empty
            } else {
                EvalOutcome::Unsupported(format!(
                    "unknown sheet `{sheet_lower}`"
                ))
            };
        };
        if !self.visiting.insert(key.clone()) {
            return EvalOutcome::Cycle(format!("{sheet_lower}!{cell_ref}"));
        }
        self.depth += 1;
        let outcome = if cell.cell_type.as_deref() == Some("e")
            || is_excel_error_literal(&cell.display_text)
        {
            EvalOutcome::ErrorCell(format!(
                "{}!{}: {}",
                cell.sheet, cell.cell_ref, cell.display_text
            ))
        } else {
            match &cell.formula {
                CellFormula::Inline(formula) => {
                    self.eval_expr(sheet_lower, formula)
                }
                CellFormula::EmptyOrShared => {
                    EvalOutcome::Unsupported(format!(
                        "{}!{}: shared/empty <f> formula cannot be deterministically recomputed",
                        cell.sheet, cell.cell_ref
                    ))
                }
                CellFormula::None
                    if matches!(
                        cell.cell_type.as_deref(),
                        None | Some("n")
                    ) =>
                {
                    match cell.cached_value.as_deref() {
                        None => EvalOutcome::Empty,
                        Some(raw) => parse_cache_f64(raw).map_or_else(
                            || {
                                EvalOutcome::Unsupported(format!(
                                    "{}!{}: unparseable numeric value `{raw}`",
                                    cell.sheet, cell.cell_ref
                                ))
                            },
                            EvalOutcome::Value,
                        ),
                    }
                }
                CellFormula::None if cell.cell_type.as_deref() == Some("b") => {
                    let cached = cell.cached_value.as_deref().unwrap_or("");
                    let token = if cached.is_empty() {
                        cell.display_text.as_str()
                    } else {
                        cached
                    };
                    let token = token.trim();
                    if token == "1" || token.eq_ignore_ascii_case("true") {
                        EvalOutcome::Value(1.0)
                    } else if token == "0"
                        || token.eq_ignore_ascii_case("false")
                    {
                        EvalOutcome::Value(0.0)
                    } else {
                        EvalOutcome::Unsupported(format!(
                            "{}!{}: unparseable boolean `{token}`",
                            cell.sheet, cell.cell_ref
                        ))
                    }
                }
                CellFormula::None => EvalOutcome::Text,
            }
        };
        self.depth -= 1;
        self.visiting.remove(&key);
        self.memo.insert(key, outcome.clone());
        outcome
    }

    pub(super) fn eval_expr(
        &mut self,
        sheet_lower: &str,
        expr: &str,
    ) -> EvalOutcome {
        eval_formula_expr(self, sheet_lower, expr)
    }
}

/// Recomputes formula cells in IEEE binary64, the same precision Excel uses,
/// and compares that result with the cached `<v>`. Integer cents stay in the
/// cross-file amount check so a 4-decimal intermediate cannot hide `1/3*3`.
pub(super) fn check_model_formula_cache(
    model: &SpreadsheetModel,
) -> CheckOutcome {
    let mut formula_cells: Vec<&CellRecord> = model
        .cells
        .values()
        .filter(|cell| !matches!(cell.formula, CellFormula::None))
        .collect();
    if formula_cells.is_empty() {
        return CheckOutcome::Pass;
    }
    formula_cells.sort_by(|a, b| {
        (&a.sheet, a.row_num, &a.cell_ref).cmp(&(
            &b.sheet,
            b.row_num,
            &b.cell_ref,
        ))
    });
    if formula_cells.len() > MAX_FORMULA_CELLS {
        return CheckOutcome::Unknown {
            reason: format!(
                "formula count ({}) exceeds budget ({MAX_FORMULA_CELLS})",
                formula_cells.len()
            ),
        };
    }

    let mut evaluator = FormulaEvaluator::new(model);
    let mut first_unknown: Option<String> = None;

    for cell in formula_cells {
        let sheet_lower = cell.sheet.to_ascii_lowercase();
        if cell.cell_type.as_deref() == Some("e")
            || is_excel_error_literal(&cell.display_text)
        {
            return CheckOutcome::Fail {
                code: "XLSX_FORMULA_ERROR".to_owned(),
                detail: format!(
                    "{}!{}: formula error value {}",
                    cell.sheet, cell.cell_ref, cell.display_text
                ),
            };
        }
        let formula_text = match &cell.formula {
            CellFormula::Inline(expr) => expr.as_str(),
            CellFormula::EmptyOrShared => {
                first_unknown.get_or_insert_with(|| {
                    format!(
                        "{}!{}: shared/empty <f> formula cannot be deterministically recomputed",
                        cell.sheet, cell.cell_ref
                    )
                });
                continue;
            }
            CellFormula::None => continue,
        };
        let Some(cached_raw) = cell.cached_value.as_deref() else {
            first_unknown.get_or_insert_with(|| {
                format!(
                    "{}!{}: formula `{formula_text}` has no cached value",
                    cell.sheet, cell.cell_ref
                )
            });
            continue;
        };
        let Some(cached) = parse_cache_f64(cached_raw) else {
            first_unknown.get_or_insert_with(|| {
                format!(
                    "{}!{}: non-numeric cached formula value `{cached_raw}`",
                    cell.sheet, cell.cell_ref
                )
            });
            continue;
        };

        match evaluator.eval_cell(&sheet_lower, &cell.cell_ref) {
            EvalOutcome::Value(computed) => {
                if !formula_values_match(computed, cached) {
                    return CheckOutcome::Fail {
                        code: "XLSX_FORMULA_CACHE_STALE".to_owned(),
                        detail: format!(
                            "{}!{}: formula `{formula_text}` evaluates to {}, cached {}",
                            cell.sheet,
                            cell.cell_ref,
                            format_excel_number(computed),
                            format_excel_number(cached)
                        ),
                    };
                }
            }
            EvalOutcome::Empty if !formula_values_match(0.0, cached) => {
                return CheckOutcome::Fail {
                    code: "XLSX_FORMULA_CACHE_STALE".to_owned(),
                    detail: format!(
                        "{}!{}: formula evaluates to 0, cached {}",
                        cell.sheet,
                        cell.cell_ref,
                        format_excel_number(cached)
                    ),
                };
            }
            EvalOutcome::Empty => {}
            EvalOutcome::Text => {
                first_unknown.get_or_insert_with(|| {
                    format!(
                        "{}!{}: formula result is not numeric",
                        cell.sheet, cell.cell_ref
                    )
                });
            }
            EvalOutcome::ErrorCell(err) => {
                return CheckOutcome::Fail {
                    code: "XLSX_FORMULA_ERROR".to_owned(),
                    detail: format!(
                        "{}!{}: formula dependency error ({err})",
                        cell.sheet, cell.cell_ref
                    ),
                };
            }
            EvalOutcome::Cycle(loc) => {
                return CheckOutcome::Fail {
                    code: "XLSX_FORMULA_CYCLE".to_owned(),
                    detail: format!("circular formula reference at {loc}"),
                };
            }
            EvalOutcome::Unsupported(reason) => {
                first_unknown.get_or_insert_with(|| {
                    format!("{}!{}: {reason}", cell.sheet, cell.cell_ref)
                });
            }
        }
    }

    first_unknown.map_or(CheckOutcome::Pass, |reason| CheckOutcome::Unknown {
        reason,
    })
}

/// In-memory workbook used by `create_xlsx` before any bytes are written.
pub struct FormulaSheetInput {
    pub name: String,
    pub cells: Vec<FormulaCellInput>,
}

pub struct FormulaCellInput {
    pub cell_ref: String,
    pub kind: FormulaCellKind,
}

pub enum FormulaCellKind {
    Blank,
    Number(f64),
    Text,
    Bool(bool),
    Formula(String),
}

/// Evaluates every formula cell. `Err` means the workbook must not be written.
pub fn evaluate_formula_cells(
    sheets: &[FormulaSheetInput],
) -> Result<Vec<(String, String, f64)>, String> {
    let model = model_from_formula_inputs(sheets)?;
    let mut evaluator = FormulaEvaluator::new(&model);
    let mut evaluated = Vec::new();
    for sheet in sheets {
        let sheet_lower = sheet.name.to_ascii_lowercase();
        for cell in &sheet.cells {
            let FormulaCellKind::Formula(_) = &cell.kind else {
                continue;
            };
            let cell_ref = cell.cell_ref.to_ascii_uppercase();
            match evaluator.eval_cell(&sheet_lower, &cell_ref) {
                EvalOutcome::Value(value) if value.is_finite() => {
                    evaluated.push((sheet.name.clone(), cell_ref, value));
                }
                EvalOutcome::Empty => {
                    evaluated.push((sheet.name.clone(), cell_ref, 0.0));
                }
                EvalOutcome::Text | EvalOutcome::Value(_) => {
                    return Err(format!(
                        "{}!{cell_ref}: formula result is not numeric",
                        sheet.name
                    ));
                }
                EvalOutcome::Cycle(location) => {
                    return Err(format!(
                        "circular formula reference at {location}"
                    ));
                }
                EvalOutcome::ErrorCell(reason)
                | EvalOutcome::Unsupported(reason) => {
                    return Err(format!("{}!{cell_ref}: {reason}", sheet.name));
                }
            }
        }
    }
    Ok(evaluated)
}

fn model_from_formula_inputs(
    sheets: &[FormulaSheetInput],
) -> Result<SpreadsheetModel, String> {
    let mut seen_sheets = HashSet::new();
    let mut cells = HashMap::new();
    let mut sheets_order = Vec::with_capacity(sheets.len());
    for sheet in sheets {
        let sheet_key = sheet.name.to_ascii_lowercase();
        if sheet.name.is_empty() || !seen_sheets.insert(sheet_key.clone()) {
            return Err(format!("duplicate or empty sheet `{}`", sheet.name));
        }
        sheets_order.push(sheet.name.clone());
        for cell in &sheet.cells {
            let Some((_, row_num)) = parse_cell_coords(&cell.cell_ref) else {
                return Err(format!(
                    "invalid cell reference `{}`",
                    cell.cell_ref
                ));
            };
            let cell_ref = cell.cell_ref.to_ascii_uppercase();
            let col: String = cell_ref
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            let mut formula = CellFormula::None;
            let (cell_type, cached_value) = match &cell.kind {
                FormulaCellKind::Blank => continue,
                FormulaCellKind::Number(value) => {
                    if !value.is_finite() {
                        return Err(format!(
                            "{}!{cell_ref}: number is not finite",
                            sheet.name
                        ));
                    }
                    (None, Some(format_excel_number(*value)))
                }
                FormulaCellKind::Text => (Some("inlineStr".to_owned()), None),
                FormulaCellKind::Bool(value) => {
                    (Some("b".to_owned()), Some(u8::from(*value).to_string()))
                }
                FormulaCellKind::Formula(expr) => {
                    formula = CellFormula::Inline(expr.clone());
                    (None, None)
                }
            };
            let record = CellRecord {
                sheet: sheet.name.clone(),
                col,
                row_num,
                cell_ref: cell_ref.clone(),
                cell_type,
                style_idx: None,
                cached_value,
                formula,
                display_text: String::new(),
            };
            if cells
                .insert((sheet_key.clone(), cell_ref.clone()), record)
                .is_some()
            {
                return Err(format!(
                    "duplicate cell {}!{cell_ref}",
                    sheet.name
                ));
            }
        }
    }
    Ok(SpreadsheetModel {
        date1904: false,
        date_style_indices: std::collections::BTreeSet::new(),
        currency_by_style: std::collections::BTreeMap::new(),
        sheets_order,
        cells,
        headers: HashMap::new(),
    })
}

#[cfg(test)]
mod precise_formula_tests {
    use super::{
        EvalOutcome, FormulaCellInput, FormulaCellKind, FormulaEvaluator,
        FormulaSheetInput, evaluate_formula_cells, model_from_formula_inputs,
    };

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
        let values = evaluate_formula_cells(&formula_sheet(vec![
            formula("A1", "=1/3*3"),
            formula("A2", "=0.00001*100000"),
            formula("A3", "=ROUND(1.5,0)"),
            formula("A4", "=ROUND(-1.5,0)"),
        ]))
        .expect("formulas");
        assert_eq!(values[0].2, 1.0);
        assert_eq!(values[1].2, 1.0);
        assert_eq!(values[2].2, 2.0);
        assert_eq!(values[3].2, -2.0);
    }

    #[test]
    fn excel_round_and_logical_references() {
        let results = evaluate_formula_cells(&formula_sheet(vec![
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
        assert_eq!(
            results.iter().map(|r| r.2).collect::<Vec<_>>(),
            [2.0, 2.0, 2.0, 3.0, 1.01, -1.01, 1.0, -130.0]
        );
    }

    #[test]
    fn cumulative_visit_budget_charges_missing_cells_without_caching_them() {
        let model =
            model_from_formula_inputs(&formula_sheet(vec![])).expect("model");
        let mut eval = FormulaEvaluator::new(&model);
        eval.remaining_visits = 3;
        assert!(matches!(
            eval.eval_expr("sheet1", "SUM(A1:A2)"),
            EvalOutcome::Value(0.0)
        ));
        assert!(
            matches!(eval.eval_expr("sheet1", "SUM(B1:B2)"), EvalOutcome::Unsupported(reason) if reason.contains("budget"))
        );
        assert!(eval.memo.is_empty());
    }

    #[test]
    fn text_arithmetic_cycles_and_unknown_functions_are_rejected() {
        let text = evaluate_formula_cells(&formula_sheet(vec![
            FormulaCellInput {
                cell_ref: "A1".to_owned(),
                kind: FormulaCellKind::Text,
            },
            formula("B1", "=A1+1"),
        ]));
        assert!(text.is_err(), "text arithmetic must not become zero");

        let cycle = evaluate_formula_cells(&formula_sheet(vec![
            formula("A1", "=B1"),
            formula("B1", "=A1"),
        ]));
        assert!(cycle.is_err());

        let unknown = evaluate_formula_cells(&formula_sheet(vec![formula(
            "A1",
            "=VLOOKUP(1,A1:A1,1,0)",
        )]));
        assert!(unknown.is_err());

        let external = evaluate_formula_cells(&formula_sheet(vec![formula(
            "A1",
            "=[Book.xlsx]Sheet1!A1",
        )]));
        assert!(external.is_err());

        let divided =
            evaluate_formula_cells(&formula_sheet(vec![formula("A1", "=1/0")]));
        assert!(divided.is_err());
    }

    #[test]
    fn cross_sheet_sum_skips_text_and_rejects_hidden_subtotal() {
        let values = evaluate_formula_cells(&[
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
                        kind: FormulaCellKind::Text,
                    },
                ],
            },
            FormulaSheetInput {
                name: "Summary".to_owned(),
                cells: vec![formula("B2", "=SUM(Data!A1:A3)")],
            },
        ])
        .expect("cross-sheet sum");
        assert_eq!(values[0].2, 10.5);

        let hidden = evaluate_formula_cells(&formula_sheet(vec![formula(
            "A1",
            "=SUBTOTAL(109,A1:A1)",
        )]));
        assert!(hidden.is_err());
    }
}
