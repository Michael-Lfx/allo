//! Excel editing operates on a sparse grid. Validate the entire workbook before patching.
mod charts;
mod dependencies;
mod layout;
mod worksheet;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use roxmltree::Document;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Package, Query, escape, patch};
use crate::verify::ooxml_spreadsheet_checks::{
    Evaluation, FormulaCellInput, FormulaCellKind, FormulaSheetInput, Scalar,
    evaluate_with_policy, formula_support, parse_cell_coords,
};
use crate::xlsx::diagnostics::Failure;

// One-based row and zero-based column, sorted in document order.
type Pos = (u32, u16);
type Area = (Pos, Pos);
type Grid = BTreeMap<Pos, Cell>;

fn address((row, col): Pos) -> String {
    rust_xlsxwriter::utility::row_col_to_cell(row - 1, col)
}

fn position(s: &str) -> Result<Pos, String> {
    if let Some((col, row)) = parse_cell_coords(s)
        && col < 512
        && address((row, col as u16)).eq_ignore_ascii_case(s)
    {
        return Ok((row, col as u16));
    }
    Err(format!("invalid or out-of-budget cell {s}"))
}

fn area(s: &str) -> Result<Area, String> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let (a, b) = (position(a)?, position(b)?);
    if a.0 > b.0 || a.1 > b.1 {
        return Err(format!("reversed range {s}"));
    }
    Ok((a, b))
}

fn contains((a, b): Area, p: Pos) -> bool {
    (a.0..=b.0).contains(&p.0) && (a.1..=b.1).contains(&p.1)
}

#[derive(Clone, PartialEq)]
enum Cell {
    Empty,
    Text(Arc<str>),
    Number(f64),
    Bool(bool),
    Formula(String, Option<Scalar>),
}

impl Cell {
    fn scalar(value: &Value) -> Result<Self, String> {
        match value {
            Value::Null => Ok(Self::Empty),
            Value::Bool(v) => Ok(Self::Bool(*v)),
            Value::Number(n) => n
                .as_f64()
                .filter(|n| n.abs() < 1e15)
                .map(Self::Number)
                .ok_or_else(|| "number out of range".to_owned()),
            Value::String(s) if s.encode_utf16().count() <= 32767 => {
                Ok(Self::Text(s.as_str().into()))
            }
            _ => Err("expected a scalar cell value".to_owned()),
        }
    }

    fn input(&self) -> FormulaCellKind {
        match self {
            Self::Empty => FormulaCellKind::Blank,
            Self::Text(s) => FormulaCellKind::Text(s.to_string()),
            Self::Number(n) => FormulaCellKind::Number(*n),
            Self::Bool(b) => FormulaCellKind::Bool(*b),
            Self::Formula(expr, _) => FormulaCellKind::Formula(expr.clone()),
        }
    }

    fn preview(&self) -> Value {
        match self {
            Self::Empty => Value::Null,
            Self::Text(s) => json!(s.chars().take(256).collect::<String>()),
            Self::Number(n) => json!(n),
            Self::Bool(b) => json!(b),
            Self::Formula(expr, cache) => {
                json!({"formula":format!("={}",expr.chars().take(256).collect::<String>()),"cached":cache})
            }
        }
    }
}

struct Sheet {
    part: String,
    cells: Grid,
    styles: BTreeMap<Pos, String>,
    merged: Vec<Area>,
    blocked: Option<String>,
    changes: BTreeSet<Pos>,
    targets: BTreeSet<Pos>,
}

type Sheets = BTreeMap<String, Sheet>;

fn load(pkg: &Package) -> Result<(Sheets, Vec<Arc<str>>), String> {
    let book =
        Document::parse(pkg.xml(pkg.main())?).map_err(|e| e.to_string())?;
    let mut strings = Vec::new();
    if pkg.names().any(|n| n == "xl/sharedStrings.xml") {
        let shared = Document::parse(pkg.xml("xl/sharedStrings.xml")?)
            .map_err(|e| e.to_string())?;
        strings.extend(
            shared
                .root_element()
                .children()
                .filter(|n| n.has_tag_name("si"))
                .map(worksheet::text),
        );
    }
    let blocked = if book.descendants().any(|n| {
        n.has_tag_name("workbookProtection")
            || (n.has_tag_name("calcPr")
                && matches!(n.attribute("fullPrecision"), Some("false" | "0")))
    }) {
        Some("protected workbook or unsupported precision".to_owned())
    } else {
        None
    };
    let mut sheets = Sheets::new();
    let mut parts = BTreeSet::new();
    for node in book.descendants().filter(|n| n.has_tag_name("sheet")) {
        let name = node.attribute("name").ok_or("missing sheet name")?;
        let rid = node
            .attributes()
            .find(|a| a.name() == "id")
            .ok_or("missing sheet relationship")?;
        let part = pkg.related(pkg.main(), rid.value())?;
        if !parts.insert(part.clone()) || sheets.contains_key(name) {
            return Err("duplicate sheet".to_owned());
        }
        let mut sheet = worksheet::parse(pkg, &part, &strings)
            .map_err(|e| format!("{name}: {e}"))?;
        if blocked.is_some() {
            sheet.blocked.clone_from(&blocked);
        }
        sheets.insert(name.to_owned(), sheet);
    }
    if sheets.is_empty() {
        return Err("no worksheets".to_owned());
    }
    Ok((sheets, strings))
}

fn evaluate(sheets: &Sheets) -> Result<Evaluation, Failure> {
    let mut inputs = Vec::new();
    let mut text_budget = crate::office_read::MAX_OFFICE_PREVIEW_BYTES;
    for (name, s) in sheets {
        if let Some(reason) = &s.blocked {
            let mut f = Failure::blocked(
                "UNSUPPORTED_WORKBOOK_FEATURE",
                "report_limitation",
            );
            if let Failure::Blocked(v) = &mut f {
                v["issues"][0]["sheet"] = json!(name);
                v["issues"][0]["reason"] = json!(reason);
            }
            return Err(f);
        }
        // Shared strings may be referenced many times. Bound expansion before materialising text.
        for c in s.cells.values() {
            if let Cell::Text(text) = c {
                text_budget = text_budget
                    .checked_sub(text.len() as u64)
                    .ok_or_else(|| {
                        Failure::blocked(
                            "EVALUATION_LIMIT",
                            "report_limitation",
                        )
                    })?;
            }
        }
        inputs.push(FormulaSheetInput {
            name: name.clone(),
            cells: s
                .cells
                .iter()
                .map(|(&p, c)| FormulaCellInput {
                    cell_ref: address(p),
                    kind: c.input(),
                })
                .collect(),
        });
    }
    evaluate_with_policy(&inputs).map_err(Failure::Blocked)
}

enum Preflight {
    Full,
    Restricted(dependencies::Graph),
}

impl Preflight {
    fn start(sheets: &Sheets) -> Result<Self, Failure> {
        let evaluation = evaluate(sheets)?;
        if evaluation.requires_preservation {
            return dependencies::Graph::source(sheets, &evaluation.values)
                .map(Self::Restricted);
        }
        Ok(Self::Full)
    }

    const fn conditional(&self) -> bool {
        !matches!(self, Self::Full)
    }
}

pub(super) fn inspect(pkg: &Package, query: &Query) -> Result<Value, String> {
    if query.slide.is_some() {
        return Err("slide is invalid for Excel".to_owned());
    }
    let (sheets, _) = load(pkg)?;
    let bounds = query.range.as_deref().map(area).transpose()?;
    let preflight = Preflight::start(&sheets);
    let conditional = preflight.as_ref().is_ok_and(Preflight::conditional);
    let restriction = preflight.err();
    let editable = restriction.is_none();
    let (restrictions, issues) = match restriction {
        Some(Failure::Blocked(v)) => {
            (vec![v["issues"].to_string()], v["issues"].clone())
        }
        Some(Failure::Host(message)) => (vec![message], json!([])),
        Some(Failure::Reconcile(_)) => {
            return Err("unexpected write during inspection".into());
        }
        None => (vec![], json!([])),
    };
    let mut cells = Vec::new();
    let styles = layout::describe(pkg)?;
    let mut summaries = Vec::new();
    let mut total = 0;
    for (name, s) in &sheets {
        if query.sheet.as_ref().is_some_and(|q| q != name) {
            continue;
        }
        let merged: Vec<_> = s
            .merged
            .iter()
            .take(32)
            .map(|&(a, b)| format!("{}:{}", address(a), address(b)))
            .collect();
        summaries.push(json!({"name":name,"used_range":worksheet::dimension(&s.cells),
            "formula_count":s.cells.values().filter(|c|matches!(c,Cell::Formula(..))).count(),
            "merged_ranges":merged,"restriction":s.blocked,"charts":charts::describe(pkg,&s.part)?}));
        for (&p, c) in &s.cells {
            if bounds.is_some_and(|b| !contains(b, p)) {
                continue;
            }
            if total >= query.cursor && cells.len() < 24 {
                cells.push(
                    json!({"sheet":name,"cell":address(p),"value":c.preview(),"style_id":s.styles.get(&p)}),
                );
            }
            total += 1;
        }
    }
    if summaries.is_empty() {
        return Err("worksheet not found".to_owned());
    }
    let next = query.cursor.saturating_add(cells.len());
    Ok(
        json!({"styles":styles,"sheets":summaries,"cells":cells,"next_cursor":(next<total).then_some(next),
        "editable":editable,"requires_dependency_check":conditional,"restrictions":restrictions,"issues":issues,"formula_support":formula_support(),
        "capabilities":{"set_cell":editable,"set_range":editable,"set_formula":editable,"append_rows":editable,"clear_cell":editable,"set_style":editable,"set_row_height":editable,"set_column_width":editable,"merge_cells":editable,"unmerge_cells":editable,"set_freeze_panes":editable,"set_conditional_format":editable,"add_chart":editable,"update_chart":editable,"remove_chart":editable}}),
    )
}

#[derive(Deserialize)]
struct Operation {
    sheet: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    SetCell {
        cell: String,
        value: Value,
    },
    SetRange {
        range: String,
        values: Vec<Vec<Value>>,
    },
    SetFormula {
        cell: String,
        formula: String,
    },
    ClearCell {
        cell: String,
    },
    AppendRows {
        rows: Vec<Vec<Value>>,
    },
}

pub(super) fn schema() -> Value {
    json!({"type":"object","required":["type","sheet"],"additionalProperties":false,
        "description":"Use cell (A1) with set_cell + scalar value, clear_cell, or set_formula + formula beginning '='. set_range uses range (A1:B2) and rectangular values. append_rows uses rows. All strings are literal text.",
        "properties":{"type":{"enum":["set_cell","set_range","set_formula","clear_cell","append_rows","set_style","set_row_height","set_column_width","merge_cells","unmerge_cells","set_freeze_panes","set_conditional_format","add_chart","update_chart","remove_chart"]},
        "sheet":{"type":"string"},"cell":{"type":"string"},"range":{"type":"string"},"formula":{"type":"string"},
        "style":{"type":"object"},"row":{"type":"integer"},"column":{"type":"string"},"height":{"type":"number"},"width":{"type":"number"},"columns":{"type":"integer"},"rule":{"type":"object"},"chart":{"type":"object"},"chart_id":{"type":"string"},
        "value":{"type":["string","number","boolean","null","object"]},"values":{"type":"array","items":{"type":"array"}},"rows":{"oneOf":[{"type":"integer"},{"type":"array","items":{"type":"array"}}]}}})
}

impl Sheet {
    fn put(&mut self, p: Pos, v: Cell) -> Result<(), String> {
        if p.0 > 1_048_576
            || p.1 >= 512
            || self.merged.iter().any(|&b| contains(b, p) && p != b.0)
        {
            return Err(format!(
                "{}: invalid, overlapping or merged target",
                address(p)
            ));
        }
        if !self.targets.insert(p) {
            return Err(format!("overlapping target {}", address(p)));
        }
        if self.cells.get(&p).unwrap_or(&Cell::Empty) != &v {
            self.changes.insert(p);
            self.cells.insert(p, v);
        }
        Ok(())
    }

    fn apply(
        &mut self,
        action: Action,
        mut scalar: impl FnMut(Pos, &Value) -> Result<Cell, String>,
    ) -> Result<(), String> {
        match action {
            Action::SetCell { cell, value } => {
                let p = position(&cell)?;
                self.put(p, scalar(p, &value)?)
            }
            Action::ClearCell { cell } => {
                self.put(position(&cell)?, Cell::Empty)
            }
            Action::SetFormula { cell, formula } => {
                let expr = formula
                    .strip_prefix('=')
                    .filter(|e| {
                        !e.trim().is_empty()
                            && !e.starts_with('=')
                            && e.len() <= 8192
                    })
                    .ok_or("invalid formula")?;
                self.put(position(&cell)?, Cell::Formula(expr.to_owned(), None))
            }
            Action::SetRange { range, values } => {
                let (a, b) = area(&range)?;
                if values.len() != (b.0 - a.0 + 1) as usize
                    || values
                        .iter()
                        .any(|r| r.len() != usize::from(b.1 - a.1 + 1))
                {
                    return Err("range dimensions do not match".to_owned());
                }
                self.fill(a, &values, scalar)
            }
            Action::AppendRows { rows } => {
                let width = rows.first().map_or(0, Vec::len);
                if width == 0
                    || width > 512
                    || rows.iter().any(|r| r.len() != width)
                {
                    return Err("append requires rectangular data".to_owned());
                }
                let last = self
                    .cells
                    .iter()
                    .rev()
                    .find(|(_, v)| !matches!(v, Cell::Empty))
                    .map_or(0, |(p, _)| p.0);
                self.fill((last + 1, 0), &rows, scalar)
            }
        }
    }

    fn fill(
        &mut self,
        (row, col): Pos,
        values: &[Vec<Value>],
        mut scalar: impl FnMut(Pos, &Value) -> Result<Cell, String>,
    ) -> Result<(), String> {
        if values.len() > 1_048_576 {
            return Err("oversized edit".into());
        }
        for (i, line) in values.iter().enumerate() {
            for (j, v) in line.iter().enumerate() {
                let p = (row + i as u32, col + j as u16);
                self.put(p, scalar(p, v)?)?;
            }
        }
        Ok(())
    }
}

pub(super) fn edit(pkg: &mut Package, ops: &[Value]) -> Result<Value, Failure> {
    let (mut sheets, strings) = load(pkg)?;
    let preflight = Preflight::start(&sheets)?;
    let has_chain = pkg.has("xl/calcChain.xml");
    // A calculation chain records formula locations, not literal inputs.
    // Retain it only when no formula is inserted, replaced or deleted.
    let formula_positions: BTreeSet<_> = sheets
        .iter()
        .flat_map(|(name, s)| {
            s.cells.iter().filter_map(move |(p, c)| {
                matches!(c, Cell::Formula(..)).then_some((name.clone(), *p))
            })
        })
        .collect();
    let mut visual = vec![];
    for (i, op) in ops.iter().enumerate() {
        let name = op["sheet"].as_str().ok_or("missing worksheet")?;
        if !sheets.contains_key(name) {
            return Err(format!("unknown sheet {name}").into());
        }
        if !matches!(
            op["type"].as_str(),
            Some(
                "set_cell"
                    | "set_range"
                    | "append_rows"
                    | "clear_cell"
                    | "set_formula"
            )
        ) {
            let mut args = op.clone();
            args.as_object_mut()
                .ok_or("expected object")?
                .remove("sheet");
            let action: layout::Edit = serde_json::from_value(args)
                .map_err(|e| format!("operation {}: {e}", i + 1))?;
            visual.push((name, action));
            continue;
        }
        let Operation { sheet, action } = serde_json::from_value(op.clone())
            .map_err(|e| format!("operation {}: {e}", i + 1))?;
        let scalar = |p: Pos, v: &Value| {
            if !v.is_object() {
                return Cell::scalar(v);
            }
            let temporal = serde_json::from_value(v.clone())
                .map_err(|_| "invalid temporal value")?;
            let (kind, value) = crate::xlsx::schema::temporal(&temporal)?;
            if visual.len() >= 1000 {
                return Err("style edit budget exceeded".into());
            }
            visual.push((
                name,
                layout::Edit::SetStyle {
                    range: address(p),
                    style: crate::xlsx::layout::Style {
                        num_format: Some(kind.code().into()),
                        ..Default::default()
                    },
                },
            ));
            Ok(Cell::Number(value))
        };
        sheets
            .get_mut(&sheet)
            .ok_or_else(|| format!("unknown sheet {sheet}"))?
            .apply(action, scalar)
            .map_err(|e| {
                let code = if e.starts_with("overlapping target") {
                    "OVERLAPPING_EDITS"
                } else if e.starts_with("invalid or out-of-budget cell") {
                    "INVALID_CELL_REFERENCE"
                } else {
                    "INVALID_OPERATION"
                };
                let mut failure = Failure::blocked(code, "fix_arguments");
                if let Failure::Blocked(v) = &mut failure {
                    v["issues"][0]["operation_index"] = json!(i + 1);
                    v["issues"][0]["sheet"] = json!(sheet);
                    v["issues"][0]["reason"] = json!(e);
                }
                failure
            })?;
    }
    if has_chain
        && sheets.iter().any(|(name, s)| {
            s.changes.iter().any(|p| {
                formula_positions.contains(&(name.clone(), *p))
                    || matches!(s.cells.get(p), Some(Cell::Formula(..)))
            })
        })
    {
        return Err(Failure::blocked(
            "CALC_CHAIN_FORMULA_CHANGE",
            "report_limitation",
        ));
    }
    let changed: usize = sheets.values().map(|s| s.changes.len()).sum();
    if changed == 0 && visual.is_empty() {
        return Err(Failure::blocked("NO_CHANGES", "fix_arguments"));
    }
    let evaluated = evaluate(&sheets)?.values;
    for (name, cell, n) in &evaluated {
        let sheet = sheets.get_mut(name).ok_or("missing formula sheet")?;
        let pos = position(cell)?;
        if let Some(Cell::Formula(_, cache)) = sheet.cells.get_mut(&pos)
            && !cache.as_ref().is_some_and(|old| old.cache_matches(n))
        {
            *cache = Some(n.clone());
            sheet.changes.insert(pos);
        }
    }
    let preserved = match preflight {
        Preflight::Full => 0,
        Preflight::Restricted(graph) => graph.check(&sheets)?,
    };
    layout::guard_objects(pkg, &sheets, &visual)?;
    for s in sheets.values() {
        if s.changes.is_empty() {
            continue;
        }
        let xml = worksheet::render(pkg.xml(&s.part)?, s)?;
        pkg.replace(&s.part, xml)?;
        let readback = worksheet::parse(pkg, &s.part, &strings)?;
        if readback.cells != s.cells
            || readback.styles != s.styles
            || readback.merged != s.merged
            || readback.blocked.is_some()
        {
            return Err(Failure::blocked(
                "CANDIDATE_MISMATCH",
                "stop_and_report",
            ));
        }
    }
    for (name, op) in &visual {
        let result = match op {
            layout::Edit::AddChart { .. }
            | layout::Edit::UpdateChart { .. }
            | layout::Edit::RemoveChart { .. } => {
                charts::apply(pkg, &sheets, name, op)
            }
            _ => layout::apply(pkg, &sheets[*name], op),
        };
        if let Err(reason) = result {
            let mut error =
                Failure::blocked("INVALID_LAYOUT_OPERATION", "fix_arguments");
            if let Failure::Blocked(v) = &mut error {
                v["issues"][0]["sheet"] = json!(name);
                v["issues"][0]["reason"] = json!(reason);
            }
            return Err(error);
        }
    }
    if changed > 0 {
        charts::refresh(pkg, &sheets, false)?;
    }
    for (name, expected) in &sheets {
        if visual.iter().any(|(n, _)| *n == name) {
            let readback = worksheet::parse(pkg, &expected.part, &strings)?;
            if readback.cells != expected.cells {
                return Err(Failure::blocked(
                    "CANDIDATE_MISMATCH",
                    "stop_and_report",
                ));
            }
        }
    }
    let anchors = edit_anchors(&sheets);
    Ok(
        json!({"cells_updated":changed,"formulas_recalculated":evaluated.len()-preserved,"formulas_preserved_cache_verified":preserved,"anchors":anchors}),
    )
}

// Use the expected edited grid, already checked against the re-opened XML.
// A cleared cell has no non-empty anchor. In that case use one surviving
// coordinate for the delivery gate; the clear itself was verified above.
fn edit_anchors(sheets: &Sheets) -> Vec<Value> {
    let mut anchors = Vec::new();
    let mut remaining = 8192_usize;
    for changed_only in [true, false] {
        for (name, sheet) in sheets {
            for (&pos, cell) in &sheet.cells {
                if changed_only && !sheet.changes.contains(&pos) {
                    continue;
                }
                let value=match cell {
                    Cell::Formula(_,Some(n))=>n.raw(), Cell::Number(n)=>crate::verify::ooxml_spreadsheet_checks::format_excel_number(*n),
                    Cell::Text(s) if !s.trim().is_empty() && s.len()<=remaining=>s.trim().to_owned(),
                    Cell::Bool(b)=>u8::from(*b).to_string(),
                    _=>continue,
                };
                let pair = json!({"anchor":format!("{name}!{}",address(pos)),"value":value});
                if let Some(left) =
                    remaining.checked_sub(pair.to_string().len() + 1)
                {
                    remaining = left;
                    anchors.push(pair);
                    if !changed_only || anchors.len() == 128 {
                        return anchors;
                    }
                }
            }
        }
        if !anchors.is_empty() {
            break;
        }
    }
    anchors
}

pub(super) fn chart_preflight(
    pkg: &mut Package,
    write: bool,
) -> Result<(), String> {
    let (sheets, _) = load(pkg)?;
    if write {
        charts::refresh(pkg, &sheets, true)?;
    }
    charts::verify(pkg, &sheets)
}
