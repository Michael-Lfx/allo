//! Read-only worksheet inspection and chart verification.
mod charts;
mod layout;
mod worksheet;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use roxmltree::Document;
use serde_json::{Value, json};

use super::{Package, Query};
use crate::verify::ooxml_spreadsheet_checks::{
    Scalar, formula_support, parse_cell_coords,
};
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

pub(super) fn inspect(pkg: &Package, query: &Query) -> Result<Value, String> {
    if query.slide.is_some() {
        return Err("slide is invalid for Excel".to_owned());
    }
    let (sheets, _) = load(pkg)?;
    let bounds = query.range.as_deref().map(area).transpose()?;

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
    Ok(json!({
        "styles":styles, "sheets":summaries, "cells":cells,
        "next_cursor":(next<total).then_some(next),
        "formula_support":formula_support()
    }))
}

pub(super) fn verify_charts(pkg: &Package) -> Result<(), String> {
    let (sheets, _) = load(pkg)?;
    charts::verify(pkg, &sheets)
}
