//! 整数分（i64）精确公式缓存重算器：固定小数运算、单元递归求值与缓存一致性校验，0 元赠品与负数退款零误报。

use std::collections::{HashMap, HashSet};

use flowy_agent_store::CheckOutcome;

use super::super::ooxml::is_excel_error_literal;
use super::formula_expr_parser::eval_formula_expr;
use super::{CellRecord, SpreadsheetModel};

/// Internal fixed-point scale (`10^4`) preserving 4 fractional digits before
/// exact half-away-from-zero conversion into integer cents (`i64`).
pub(super) const FIXED_SCALE: i128 = 10_000;
const MAX_FORMULA_CELLS: usize = 50_000;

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
    let shift = 4_i32
        .checked_add(exp)?
        .checked_sub(i32::try_from(frac_part.len()).ok()?)?;
    let val = trimmed.parse::<i128>().ok()?;
    let scaled = if shift >= 0 {
        val.checked_mul(10_i128.checked_pow(u32::try_from(shift).ok()?)?)?
    } else {
        let denom = 10_i128.checked_pow(u32::try_from(-shift).ok()?)?;
        val.checked_add(denom / 2)? / denom
    };
    Some(if neg { scaled.checked_neg()? } else { scaled })
}

/// Converts a `10^4`-scaled value into exact integer cents (`i64`).
pub(super) fn fixed_to_cents_i64(scaled: i128) -> Option<i64> {
    let adjusted = if scaled >= 0 {
        scaled.checked_add(50)?
    } else {
        scaled.checked_sub(50)?
    };
    i64::try_from(adjusted / 100).ok()
}

pub(super) fn fixed_mul(a: i128, b: i128) -> Option<i128> {
    let prod = a.checked_mul(b)?;
    let half = FIXED_SCALE / 2;
    let adj = if prod >= 0 {
        prod.checked_add(half)?
    } else {
        prod.checked_sub(half)?
    };
    Some(adj / FIXED_SCALE)
}

pub(super) fn fixed_div(a: i128, b: i128) -> Result<i128, &'static str> {
    if b == 0 {
        return Err("division by zero");
    }
    let num = a.checked_mul(FIXED_SCALE).ok_or("numeric overflow")?;
    let half = b.abs() / 2;
    let delta = if (num >= 0) == (b >= 0) {
        if num >= 0 { half } else { -half }
    } else if num >= 0 {
        -half
    } else {
        half
    };
    Ok(num.checked_add(delta).ok_or("numeric overflow")? / b)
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
    (row >= 1).then_some((col.checked_sub(1)?, row))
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
    Value(i128),
    Empty,
    ErrorCell(String),
    Unsupported(String),
    Cycle(String),
}

pub(super) struct FormulaEvaluator<'model> {
    model: &'model SpreadsheetModel,
    memo: HashMap<(String, String), EvalOutcome>,
    visiting: HashSet<(String, String)>,
}

impl<'model> FormulaEvaluator<'model> {
    fn new(model: &'model SpreadsheetModel) -> Self {
        Self {
            model,
            memo: HashMap::new(),
            visiting: HashSet::new(),
        }
    }

    pub(super) fn eval_cell(
        &mut self,
        sheet_lower: &str,
        cell_ref: &str,
    ) -> EvalOutcome {
        let key = (sheet_lower.to_owned(), cell_ref.to_ascii_uppercase());
        if let Some(cached) = self.memo.get(&key) {
            return cached.clone();
        }
        if !self.visiting.insert(key.clone()) {
            return EvalOutcome::Cycle(format!("{sheet_lower}!{cell_ref}"));
        }
        let outcome = match self.model.cells.get(&key) {
            None => EvalOutcome::Empty,
            Some(cell) => {
                if cell.cell_type.as_deref() == Some("e")
                    || is_excel_error_literal(&cell.display_text)
                {
                    EvalOutcome::ErrorCell(format!(
                        "{}!{}: {}",
                        cell.sheet, cell.cell_ref, cell.display_text
                    ))
                } else if let Some(formula) = cell.formula.as_deref() {
                    self.eval_expr(sheet_lower, formula)
                } else if matches!(cell.cell_type.as_deref(), None | Some("n"))
                {
                    cell.cached_value
                        .as_deref()
                        .and_then(parse_fixed_scaled)
                        .map_or(EvalOutcome::Empty, EvalOutcome::Value)
                } else {
                    EvalOutcome::Empty
                }
            }
        };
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

/// Recomputes every formula cell in exact integer cents (`i64`) and compares
/// against cached `<v>` values. Business-level sign/zero rules stay OFF by
/// default so 0-yuan gift rows and negative refund rows never false-positive.
pub(super) fn check_model_formula_cache(
    model: &SpreadsheetModel,
) -> CheckOutcome {
    let mut formula_cells: Vec<&CellRecord> = model
        .cells
        .values()
        .filter(|cell| cell.formula.is_some())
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
        let Some(cached_raw) = cell.cached_value.as_deref() else {
            first_unknown.get_or_insert_with(|| {
                format!(
                    "{}!{}: formula `{}` has no cached value",
                    cell.sheet,
                    cell.cell_ref,
                    cell.formula.as_deref().unwrap_or("")
                )
            });
            continue;
        };
        let Some(cached_cents) =
            parse_fixed_scaled(cached_raw).and_then(fixed_to_cents_i64)
        else {
            first_unknown.get_or_insert_with(|| {
                format!(
                    "{}!{}: non-numeric cached formula value `{cached_raw}`",
                    cell.sheet, cell.cell_ref
                )
            });
            continue;
        };

        match evaluator.eval_cell(&sheet_lower, &cell.cell_ref) {
            EvalOutcome::Value(scaled) => {
                let Some(recomputed_cents) = fixed_to_cents_i64(scaled) else {
                    return CheckOutcome::Unknown {
                        reason: format!(
                            "{}!{}: recomputed value out of i64 cent range",
                            cell.sheet, cell.cell_ref
                        ),
                    };
                };
                if recomputed_cents != cached_cents {
                    return CheckOutcome::Fail {
                        code: "XLSX_FORMULA_CACHE_STALE".to_owned(),
                        detail: format!(
                            "{}!{}: formula `{}` evaluates to {} cents, cached {} cents",
                            cell.sheet,
                            cell.cell_ref,
                            cell.formula.as_deref().unwrap_or(""),
                            recomputed_cents,
                            cached_cents
                        ),
                    };
                }
            }
            EvalOutcome::Empty if cached_cents != 0 => {
                return CheckOutcome::Fail {
                    code: "XLSX_FORMULA_CACHE_STALE".to_owned(),
                    detail: format!(
                        "{}!{}: formula evaluates to 0 cents, cached {} cents",
                        cell.sheet, cell.cell_ref, cached_cents
                    ),
                };
            }
            EvalOutcome::Empty => {}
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
