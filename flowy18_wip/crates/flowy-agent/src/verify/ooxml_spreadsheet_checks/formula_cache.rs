//! Rebuild inputs from OOXML and compare typed caches without feeding them to the engine.
use super::{
    CellFormula, CheckOutcome, FormulaCellInput, FormulaCellKind as Kind,
    FormulaSheetInput, Scalar, SpreadsheetModel, evaluate_checked,
};

pub(super) fn check_model_formula_cache(
    model: &SpreadsheetModel,
) -> CheckOutcome {
    let mut has_formula = false;
    for c in model
        .cells
        .iter()
        .filter(|c| !matches!(c.formula, CellFormula::None))
    {
        has_formula = true;
        if c.is_error() {
            return CheckOutcome::Fail {
                code: "XLSX_FORMULA_ERROR".into(),
                detail: format!(
                    "{}!{}: {}",
                    c.sheet, c.cell_ref, c.display_text
                ),
            };
        }
    }
    if !has_formula {
        return CheckOutcome::Pass;
    }
    let mut inputs = Vec::new();
    let mut ordered = model.cells.iter().peekable();
    for sheet in &model.sheets_order {
        let mut cells = Vec::new();
        while let Some(c) = ordered.next_if(|c| &c.sheet == sheet) {
            let kind = match &c.formula {
                CellFormula::Inline(f) => Kind::Formula(f.clone()),
                CellFormula::EmptyOrShared => {
                    return CheckOutcome::Unknown {
                        reason: "unsupported shared formula".into(),
                    };
                }
                CellFormula::None => match c.cell_type.as_deref() {
                    Some("b") => match c.display_text.as_ref() {
                        "1" | "true" => Kind::Bool(true),
                        "0" | "false" => Kind::Bool(false),
                        _ => {
                            return CheckOutcome::Unknown {
                                reason: format!(
                                    "invalid boolean {}",
                                    c.cell_ref
                                ),
                            };
                        }
                    },
                    Some("s" | "str" | "inlineStr") => {
                        Kind::Text(c.display_text.to_string())
                    }
                    _ if c.display_text.is_empty() => Kind::Blank,
                    _ => match c.display_text.parse::<f64>() {
                        Ok(n) if n.is_finite() => Kind::Number(n),
                        _ => {
                            return CheckOutcome::Unknown {
                                reason: format!(
                                    "invalid literal {}",
                                    c.cell_ref
                                ),
                            };
                        }
                    },
                },
            };
            cells.push(FormulaCellInput {
                cell_ref: c.cell_ref.clone(),
                kind,
            });
        }
        inputs.push(FormulaSheetInput {
            name: sheet.clone(),
            cells,
        });
    }
    let results = match evaluate_checked(&inputs) {
        Ok(v) => v,
        Err(e) if e["issues"][0]["code"] == "CIRCULAR_REFERENCE" => {
            return CheckOutcome::Fail {
                code: "XLSX_FORMULA_CYCLE".into(),
                detail: e["issues"][0].to_string(),
            };
        }
        Err(e) => {
            return CheckOutcome::Unknown {
                reason: e.to_string(),
            };
        }
    };
    for (s, a, v) in results {
        let Some(c) = model.get(&(s.to_ascii_lowercase(), a.clone())) else {
            return CheckOutcome::Unknown {
                reason: format!("{s}!{a}: missing formula cell"),
            };
        };
        if !c.has_cache {
            return CheckOutcome::Unknown {
                reason: format!("{s}!{a}: missing formula cache"),
            };
        }
        if c.cell_type.as_deref().unwrap_or("n") != v.kind()
            || !match &v {
                Scalar::Number(n) => {
                    c.display_text.parse::<f64>().is_ok_and(|m| {
                        super::precision::formula_values_match(*n, m)
                    })
                }
                _ => c.display_text.as_ref() == v.raw(),
            }
        {
            return CheckOutcome::Fail {
                code: "XLSX_FORMULA_CACHE_STALE".into(),
                detail: format!(
                    "{s}!{a} evaluates to {}, cached {}",
                    v.raw(),
                    c.display_text
                ),
            };
        }
    }
    CheckOutcome::Pass
}
