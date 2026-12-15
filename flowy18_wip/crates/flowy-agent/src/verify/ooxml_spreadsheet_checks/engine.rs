//! Offline, bounded scalar Formualizer adapter. The resolver never opens files.
use super::{
    FormulaCellKind as Kind, FormulaSheetInput, Scalar, calculation::Values,
    formula_functions::MAX_RANGE_CELLS, parse_cell_coords, static_refs,
};
use formualizer_common::{ExcelError, LiteralValue as V};
use formualizer_eval::{
    engine::{Engine, EvalConfig},
    traits::{
        EvaluationContext, FunctionProvider, NamedRangeResolver, Range,
        RangeResolver, ReferenceResolver, Resolver, SourceResolver, Table,
        TableResolver,
    },
};
use formualizer_parse::{ExcelErrorKind, parser::TableReference};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct Local;
fn denied() -> ExcelError {
    ExcelError::new(ExcelErrorKind::Ref)
}
impl ReferenceResolver for Local {
    fn resolve_cell_reference(
        &self,
        _: Option<&str>,
        _: u32,
        _: u32,
    ) -> Result<V, ExcelError> {
        Ok(V::Empty)
    }
}
impl RangeResolver for Local {
    fn resolve_range_reference(
        &self,
        _: Option<&str>,
        _: Option<u32>,
        _: Option<u32>,
        _: Option<u32>,
        _: Option<u32>,
    ) -> Result<Box<dyn Range>, ExcelError> {
        Err(denied())
    }
}
impl NamedRangeResolver for Local {
    fn resolve_named_range_reference(
        &self,
        _: &str,
    ) -> Result<Vec<Vec<V>>, ExcelError> {
        Err(denied())
    }
}
impl TableResolver for Local {
    fn resolve_table_reference(
        &self,
        _: &TableReference,
    ) -> Result<Box<dyn Table>, ExcelError> {
        Err(denied())
    }
}
impl SourceResolver for Local {}
impl Resolver for Local {}
impl EvaluationContext for Local {}
impl FunctionProvider for Local {
    fn get_function(
        &self,
        ns: &str,
        name: &str,
    ) -> Option<std::sync::Arc<dyn formualizer_eval::function::Function>> {
        formualizer_eval::function_registry::get(ns, name)
    }
}
fn blocked(issues: Vec<Value>) -> Value {
    json!({"status":"blocked","stage":"preflight","side_effect":"none","truncated":issues.len()>16,"issues":issues.into_iter().take(16).collect::<Vec<_>>(),"formula_support":super::formula_support()})
}
pub(super) fn issue(
    code: &str,
    sheet: &str,
    cell: &str,
    reason: &str,
) -> Value {
    json!({"sheet":sheet,"cell":cell,"code":code,"reason":reason,"next_action":"change_formula"})
}
type Key = (String, u32, u32);
pub fn evaluate_checked(sheets: &[FormulaSheetInput]) -> Result<Values, Value> {
    evaluate_with_policy(sheets).map(|evaluation| evaluation.values)
}

pub struct Evaluation {
    pub values: Values,
    pub requires_preservation: bool,
}

pub fn evaluate_with_policy(
    sheets: &[FormulaSheetInput],
) -> Result<Evaluation, Value> {
    let mut requires_preservation = false;
    if !sheets
        .iter()
        .any(|s| s.cells.iter().any(|c| matches!(c.kind, Kind::Formula(_))))
    {
        return Ok(Evaluation {
            values: vec![],
            requires_preservation,
        });
    }
    let mut cfg = EvalConfig {
        enable_parallel: false,
        max_threads: Some(1),
        ..EvalConfig::default()
    };
    cfg.evaluation_budgets.admission.graph_vertex_hard_limit = Some(300_000);
    cfg.evaluation_budgets.deadline.max_elapsed =
        Some(std::time::Duration::from_secs(5));
    cfg.max_memory_mb = Some(96);
    cfg.range_expansion_limit = MAX_RANGE_CELLS;
    let Some(first) = sheets.first() else {
        return Ok(Evaluation {
            values: vec![],
            requires_preservation,
        });
    };
    cfg.default_sheet_name.clone_from(&first.name);
    let mut engine = Engine::new(Local, cfg);
    let names = sheets
        .iter()
        .map(|s| s.name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    if names.len() != sheets.len() || names.contains("") {
        return Err(blocked(vec![issue(
            "INVALID_CELL_REFERENCE",
            "",
            "",
            "ambiguous worksheet names",
        )]));
    }
    let failure = |e: ExcelError| {
        blocked(vec![issue("INVALID_FORMULA", "", "", &e.to_string())])
    };
    let mut tasks = Vec::new();
    let mut graph = BTreeMap::new();
    let mut issues = Vec::new();
    let mut remaining = static_refs::EDGE_BUDGET;
    for (i, s) in sheets.iter().enumerate() {
        if i != 0 {
            engine.add_sheet(&s.name).map_err(failure)?;
        }
        for c in &s.cells {
            let Some((col, row)) = parse_cell_coords(&c.cell_ref) else {
                return Err(blocked(vec![issue(
                    "INVALID_CELL_REFERENCE",
                    &s.name,
                    &c.cell_ref,
                    "invalid address",
                )]));
            };
            let col = col as u32 + 1;
            let val = match &c.kind {
                Kind::Blank => continue,
                Kind::Number(n) if n.is_finite() => V::Number(*n),
                Kind::Number(_) => {
                    return Err(blocked(vec![issue(
                        "INVALID_FORMULA",
                        &s.name,
                        &c.cell_ref,
                        "non-finite input",
                    )]));
                }
                Kind::Text(t) => V::Text(t.clone()),
                Kind::Bool(b) => V::Boolean(*b),
                Kind::Formula(expr) => {
                    if tasks.len() >= super::MAX_FORMULAS {
                        return Err(blocked(vec![issue(
                            "EVALUATION_LIMIT",
                            &s.name,
                            &c.cell_ref,
                            "formula count",
                        )]));
                    }
                    match static_refs::inspect(
                        &s.name,
                        &c.cell_ref,
                        expr,
                        &mut remaining,
                    ) {
                        Ok((ast, refs)) => {
                            requires_preservation |= refs.preserve;
                            let mut deps = Vec::new();
                            for area in refs.areas {
                                if !names.contains(&area.sheet) {
                                    return Err(blocked(vec![issue(
                                        "INVALID_FORMULA",
                                        &s.name,
                                        &c.cell_ref,
                                        "unknown sheet",
                                    )]));
                                }
                                deps.extend(area.positions().map(|(r, c)| {
                                    (area.sheet.clone(), r, u32::from(c) + 1)
                                }));
                            }
                            graph.insert(
                                (s.name.to_ascii_lowercase(), row, col),
                                deps,
                            );
                            tasks.push((&s.name, &c.cell_ref, row, col, ast));
                        }
                        Err(e) => {
                            issues.push(e);
                            if issues.len() > 16 {
                                return Err(blocked(issues));
                            }
                        }
                    }
                    continue;
                }
            };
            engine
                .set_cell_value(&s.name, row, col, val)
                .map_err(failure)?;
        }
    }
    if !issues.is_empty() {
        return Err(blocked(issues));
    }
    // Remove terminal vertices in linear time. Include dependencies in untaken IF branches.
    let mut pending = BTreeMap::new();
    let mut reverse: BTreeMap<&Key, Vec<&Key>> = BTreeMap::new();
    let mut ready = Vec::new();
    for (k, deps) in &graph {
        let mut count = 0;
        for d in deps.iter().filter(|d| graph.contains_key(*d)) {
            reverse.entry(d).or_default().push(k);
            count += 1;
        }
        if count == 0 {
            ready.push(k);
        }
        pending.insert(k, count);
    }
    while let Some(k) = ready.pop() {
        pending.remove(k);
        for parent in reverse.get(k).into_iter().flatten() {
            if let Some(n) = pending.get_mut(parent) {
                *n -= 1;
                if *n == 0 {
                    ready.push(parent);
                }
            }
        }
    }
    if !pending.is_empty() {
        return Err(blocked(
            pending
                .keys()
                .take(17)
                .map(|(s, r, c)| {
                    issue(
                        "CIRCULAR_REFERENCE",
                        s,
                        &rust_xlsxwriter::utility::row_col_to_cell(
                            r - 1,
                            (c - 1) as u16,
                        ),
                        "cyclic dependency",
                    )
                })
                .collect(),
        ));
    }
    let mut keys = Vec::new();
    for (s, a, r, c, ast) in tasks {
        engine.set_cell_formula(s, r, c, ast).map_err(failure)?;
        keys.push((s, a, r, c));
    }
    engine.evaluate_all().map_err(failure)?;
    let mut results = Vec::new();
    for (s, a, r, c) in keys {
        let invalid =
            |why: &str| blocked(vec![issue("INVALID_FORMULA", s, a, why)]);
        let val = engine
            .get_cell_value(s, r, c)
            .ok_or_else(|| invalid("missing result"))?;
        let result = match val {
            V::Text(t) if t.len() <= 32767 => Scalar::Text(t),
            V::Boolean(b) => Scalar::Bool(b),
            V::Error(e) => return Err(invalid(&e.to_string())),
            v => Scalar::Number(
                v.as_serial_number()
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| invalid("expected finite scalar result"))?,
            ),
        };
        results.push((s.clone(), a.clone(), result));
    }
    Ok(Evaluation {
        values: results,
        requires_preservation,
    })
}
