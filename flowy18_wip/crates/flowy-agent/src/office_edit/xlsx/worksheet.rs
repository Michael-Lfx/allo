//! Read the original cell grid and worksheet dimensions.
use std::collections::BTreeMap;
use std::sync::Arc;

use roxmltree::{Document, Node};

use super::{Cell, Grid, Package, Sheet, address, area, position};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

pub(super) fn text(node: Node<'_, '_>) -> Arc<str> {
    node.descendants()
        .filter(|n| n.has_tag_name("t"))
        .filter_map(|n| n.text())
        .collect::<String>()
        .into()
}

fn parse_cell(n: Node<'_, '_>, strings: &[Arc<str>]) -> Result<Cell, String> {
    let kind = n.attribute("t").unwrap_or("n");
    let raw = n.children().find(|c| c.has_tag_name("v")).and_then(|v| {
        if kind == "str" {
            Some(v.text().unwrap_or_default())
        } else {
            v.text()
        }
    });
    let number = || -> Result<Option<f64>, String> {
        raw.map(|v| {
            v.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| "invalid numeric value".to_owned())
        })
        .transpose()
    };
    if let Some(f) = n.children().find(|c| c.has_tag_name("f")) {
        if (!matches!(f.attribute("t"), None | Some("normal"))
            && !crate::verify::ooxml_spreadsheet_checks::scalar_lookup(
                f,
                n.attribute("r").unwrap_or(""),
            ))
            || !matches!(kind, "n" | "b" | "str")
        {
            return Err("shared, array or non-numeric formula".to_owned());
        }
        return Ok(Cell::Formula(
            f.text().ok_or("empty formula")?.to_owned(),
            match kind {
                "str" => raw.map(|s| super::Scalar::Text(s.to_owned())),
                "b" => match raw {
                    Some("1") => Some(super::Scalar::Bool(true)),
                    Some("0") => Some(super::Scalar::Bool(false)),
                    _ => return Err("invalid boolean cache".into()),
                },
                _ => number()?.map(super::Scalar::Number),
            },
        ));
    }
    match (kind, raw) {
        ("inlineStr", _) => Ok(Cell::Text(text(n))),
        ("n", _) => Ok(number()?.map_or(Cell::Empty, Cell::Number)),
        ("s", Some(v)) => v
            .parse::<usize>()
            .ok()
            .and_then(|i| strings.get(i))
            .cloned()
            .map(Cell::Text)
            .ok_or_else(|| "invalid shared string index".to_owned()),
        ("b", Some("1" | "true")) => Ok(Cell::Bool(true)),
        ("b", Some("0" | "false")) => Ok(Cell::Bool(false)),
        _ => Err(format!("unsupported cell type {kind}")),
    }
}

pub(super) fn parse(
    pkg: &Package,
    part: &str,
    strings: &[Arc<str>],
) -> Result<Sheet, String> {
    let doc = Document::parse(pkg.xml(part)?).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "worksheet"))
        || root.default_namespace() != Some(NS)
    {
        return Err("unsupported worksheet namespace".to_owned());
    }
    let mut sheet = Sheet {
        part: part.to_owned(),
        cells: Grid::new(),
        styles: BTreeMap::new(),
        merged: Vec::new(),
        blocked: None,
    };
    for node in root.descendants().filter(Node::is_element) {
        match node.tag_name().name() {
            "mergeCell" => sheet.merged.push(area(
                node.attribute("ref").ok_or("missing merge range")?,
            )?),
            "sheetProtection" | "oleObjects" => {
                sheet.blocked =
                    Some(format!("unsupported {}", node.tag_name().name()));
            }
            "row" if node.attribute("hidden") == Some("1") => {
                sheet.blocked =
                    Some("hidden rows may affect SUBTOTAL".to_owned());
            }
            _ => {}
        }
    }
    let data = root
        .children()
        .find(|n| n.has_tag_name((NS, "sheetData")))
        .ok_or("missing sheetData")?;
    let mut last = 0;
    for row in data.children().filter(Node::is_element) {
        let id = row_number(row)?;
        if id <= last || !row.has_tag_name((NS, "row")) {
            return Err("invalid row order".to_owned());
        }
        last = id;
        let mut prev = None;
        for n in row.children().filter(|n| n.has_tag_name((NS, "c"))) {
            let r = n.attribute("r").ok_or("missing cell reference")?;
            let p = position(r)?;
            if p.0 != id || prev >= Some(p) {
                return Err(format!("{r}: invalid cell order"));
            }
            prev = Some(p);
            if let Some(style) = n.attribute("s") {
                sheet.styles.insert(p, style.to_owned());
            }
            let value = match parse_cell(n, strings) {
                Ok(v) => v,
                Err(e) => {
                    sheet.blocked = Some(format!("{r}: {e}"));
                    continue;
                }
            };
            sheet.cells.insert(p, value);
        }
    }
    Ok(sheet)
}

fn row_number(n: Node<'_, '_>) -> Result<u32, String> {
    n.attribute("r")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|r| (1..=1_048_576).contains(r))
        .ok_or_else(|| "missing or invalid row number".to_owned())
}

pub(super) fn dimension(grid: &Grid) -> String {
    let Some((&a, _)) = grid.first_key_value() else {
        return "A1".to_owned();
    };
    let mut min = a;
    let mut max = a;
    for &(row, col) in grid.keys() {
        min.1 = min.1.min(col);
        max = (row, max.1.max(col));
    }
    if min == max {
        address(min)
    } else {
        format!("{}:{}", address(min), address(max))
    }
}
