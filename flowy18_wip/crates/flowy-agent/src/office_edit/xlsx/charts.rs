use super::{
    Cell, Package, Sheets,
    layout::{child, doc},
};
use crate::verify::ooxml_spreadsheet_checks::parse_cell_coords;
use roxmltree::Node;
use serde_json::{Value, json};
use std::collections::BTreeSet;
const REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
fn rels(part: &str) -> Result<String, String> {
    let (dir, file) = part.rsplit_once('/').ok_or("invalid part")?;
    Ok(format!("{dir}/_rels/{file}.rels"))
}
fn relation(n: Node<'_, '_>) -> Result<String, String> {
    n.attribute((REL, "id"))
        .map(str::to_owned)
        .ok_or_else(|| "missing drawing relationship".into())
}
fn drawing(pkg: &Package, part: &str) -> Result<Option<String>, String> {
    let xml = pkg.part_text(part)?;
    let d = doc(&xml)?;
    child(d.root_element(), "drawing")
        .map(|n| pkg.related(part, &relation(n)?))
        .transpose()
}
fn simple(d: &roxmltree::Document<'_>) -> bool {
    let kinds = d
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().ends_with("Chart"))
        .collect::<Vec<_>>();
    kinds.len() == 1
        && matches!(
            kinds[0].tag_name().name(),
            "barChart" | "lineChart" | "pieChart"
        )
        && !d.descendants().any(|n| {
            matches!(
                n.tag_name().name(),
                "externalData"
                    | "pivotSource"
                    | "multiLvlStrRef"
                    | "filteredSeries"
                    | "externalDataRef"
            )
        })
}
// Editing replaces the entire anchor. Only a standalone graphic frame
// is safe: a group or alternate representation may own unrelated objects.
fn standalone_anchor<'a, 'input>(
    chart: Node<'a, 'input>,
) -> Option<Node<'a, 'input>> {
    let frame = chart.ancestors().find(|n| n.has_tag_name("graphicFrame"))?;
    let anchor = frame.parent()?;
    if !matches!(anchor.tag_name().name(), "twoCellAnchor" | "oneCellAnchor")
        || anchor.children().filter(Node::is_element).any(|n| {
            n != frame
                && !matches!(
                    n.tag_name().name(),
                    "from" | "to" | "ext" | "clientData"
                )
        })
        || frame
            .descendants()
            .filter(|n| n.has_tag_name((C, "chart")))
            .count()
            != 1
    {
        return None;
    }
    Some(anchor)
}

pub(super) fn describe(
    pkg: &Package,
    part: &str,
) -> Result<Vec<Value>, String> {
    let Some(draw) = drawing(pkg, part)? else {
        return Ok(vec![]);
    };
    let xml = pkg.part_text(&draw)?;
    let mut charts = vec![];
    for n in doc(&xml)?
        .descendants()
        .filter(|n| n.has_tag_name((C, "chart")))
    {
        let id = relation(n)?;
        let path = pkg.related(&draw, &id)?;
        let data = pkg.part_text(&path)?;
        let chart = doc(&data)?;
        let ranges = chart
            .descendants()
            .filter(|e| e.has_tag_name((C, "f")))
            .filter_map(|e| e.text())
            .take(32)
            .collect::<Vec<_>>();
        let title =
            chart
                .descendants()
                .find(|n| n.has_tag_name("title"))
                .map(|n| {
                    n.descendants()
                        .filter(|n| n.has_tag_name("t"))
                        .filter_map(|n| n.text())
                        .collect::<String>()
                });
        charts.push(json!({"chart_id":id,"title":title,"ranges":ranges,"editable":standalone_anchor(n).is_some()&&simple(&chart)&&!pkg.has(&rels(&path)?)&&!chart.descendants().any(|node|node.has_tag_name("extLst"))}));
    }
    Ok(charts)
}
fn value(cell: &Cell) -> Option<String> {
    match cell {
        Cell::Empty => None,
        Cell::Number(n) => Some(n.to_string()),
        Cell::Text(t) => Some(t.to_string()),
        Cell::Bool(b) => Some(u8::from(*b).to_string()),
        Cell::Formula(_, v) => v
            .as_ref()
            .map(crate::verify::ooxml_spreadsheet_checks::Scalar::raw),
    }
}
type Rect = (u32, u16, u32, u16);
fn address(s: &str) -> Result<(u32, u16), String> {
    let (c, r) =
        parse_cell_coords(s).ok_or_else(|| format!("invalid address {s}"))?;
    if c >= 512 {
        return Err("column exceeds limit".into());
    }
    Ok((r - 1, c as u16))
}
fn rect(raw: &str) -> Result<Rect, String> {
    let (start, end) = raw.split_once(':').unwrap_or((raw, raw));
    let (r, c) = address(start)?;
    let (last_row, last_col) = address(end)?;
    if r > last_row
        || c > last_col
        || u64::from(last_row - r + 1) * u64::from(last_col - c + 1) > 100_000
    {
        return Err(format!("invalid or excessive area {raw}"));
    }
    Ok((r, c, last_row, last_col))
}
fn source(s: &str, default: &str) -> Result<(String, Rect), String> {
    let (sheet, area) = s.rsplit_once('!').unwrap_or((default, s));
    let sheet = sheet
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .map_or_else(|| sheet.to_owned(), |s| s.replace("''", "'"));
    let range = rect(&area.replace('$', ""))?;
    if range.1 != range.3
        || range.2 - range.0 >= 10_000
        || sheet.contains(['[', ']', ':'])
    {
        return Err(
            "chart requires local columns of at most 10000 points".into()
        );
    }
    Ok((sheet, range))
}
fn reconcile(
    data: &str,
    sheets: &Sheets,
    budget: &mut usize,
) -> Result<(), String> {
    let document = doc(data)?;
    let supported = simple(&document);
    let mut lengths = std::collections::HashMap::new();
    // Titles, including axis titles, can reference cells outside any series.
    for f in document.descendants().filter(|n| n.has_tag_name((C, "f"))) {
        let Some(parent) = f.parent() else { continue };
        let raw = f.text().ok_or("empty chart source")?;
        let (sheet, (a, b, last, _)) = match source(raw, "") {
            Ok(v) => v,
            Err(_) if !supported => continue,
            Err(_) => {
                return Err(format!("unsupported chart source {raw}"));
            }
        };
        let grid = sheets
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&sheet))
            .map(|(_, s)| s)
            .ok_or("unknown chart sheet")?;
        let is_value = parent.parent().is_some_and(|p| p.has_tag_name("val"));
        let category = parent.parent().is_some_and(|p| p.has_tag_name("cat"));
        if (is_value || category)
            && let Some(series) =
                f.ancestors().find(|n| n.has_tag_name((C, "ser")))
        {
            let len = last - a + 1;
            if supported
                && lengths
                    .insert(series.id(), len)
                    .is_some_and(|old| old != len)
            {
                return Err("unequal chart ranges".into());
            }
        }
        if !supported {
            continue;
        }
        if !matches!(parent.tag_name().name(), "numRef" | "strRef") {
            return Err("unsupported series".into());
        }
        let num = parent.has_tag_name("numRef");
        let tag = if num { "numCache" } else { "strCache" };
        let cache = child(parent, tag);
        let mut values = vec![];
        for r in a..=last {
            *budget =
                budget.checked_sub(1).ok_or("chart point budget exceeded")?;
            let cell = grid.cells.get(&(r + 1, b));
            let v = cell.and_then(value);
            if let Some(text) = &v
                && (is_value || num)
                && (!text.parse::<f64>().is_ok_and(f64::is_finite)
                    || matches!(cell, Some(Cell::Text(_))))
            {
                return Err(format!("non-numeric chart values {raw}"));
            }
            values.push(v);
        }
        {
            let cache = cache.ok_or("chart cache missing")?;
            if child(cache, "ptCount")
                .and_then(|p| p.attribute("val")?.parse::<usize>().ok())
                != Some(values.len())
            {
                return Err("chart count mismatch".into());
            }
            let mut actual = vec![None; values.len()];
            for p in cache.children().filter(|p| p.has_tag_name("pt")) {
                let i = p
                    .attribute("idx")
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or("invalid chart index")?;
                let slot =
                    actual.get_mut(i).ok_or("chart index outside range")?;
                if slot.is_some() {
                    return Err("duplicate chart index".into());
                }
                *slot = child(p, "v").and_then(|n| n.text()).map(str::to_owned);
            }
            for (x, y) in values.iter().zip(&actual) {
                if x != y
                    && !(num
                        && x.as_deref()
                            .and_then(|n| n.parse::<f64>().ok())
                            .is_some_and(|n| {
                                y.as_deref().and_then(|m| m.parse().ok())
                                    == Some(n)
                            }))
                {
                    return Err(format!("stale chart cache {raw}"));
                }
            }
        }
    }
    Ok(())
}
fn paths(pkg: &Package) -> Vec<String> {
    pkg.names()
        .filter(|n| {
            n.starts_with("xl/charts/")
                && n.as_bytes().ends_with(b".xml")
                && !n.contains("/_rels/")
                && pkg.has(n)
        })
        .map(str::to_owned)
        .collect()
}
pub(super) fn verify(pkg: &Package, sheets: &Sheets) -> Result<(), String> {
    let mut linked = BTreeSet::new();
    for s in sheets.values() {
        let Some(draw) = drawing(pkg, &s.part)? else {
            continue;
        };
        let xml = pkg.part_text(&draw)?;
        let parsed = doc(&xml)?;
        let mut shapes = BTreeSet::new();
        for n in parsed.descendants().filter(Node::is_element) {
            if n.has_tag_name("cNvPr")
                && !shapes.insert(
                    n.attribute("id").ok_or("missing drawing object id")?,
                )
            {
                return Err("duplicate drawing object id".into());
            }
            if n.has_tag_name((C, "chart")) {
                let path = pkg.related(&draw, &relation(n)?)?;
                if !linked.insert(path.clone())
                    || !path.starts_with("xl/charts/")
                {
                    return Err("invalid or shared chart target".into());
                }
            }
        }
    }
    let mut budget = 200_000;
    for name in paths(pkg) {
        if name.starts_with("xl/charts/chart") && !linked.contains(&name) {
            return Err("orphan chart part".into());
        }
        reconcile(&pkg.part_text(&name)?, sheets, &mut budget)?;
    }
    Ok(())
}
