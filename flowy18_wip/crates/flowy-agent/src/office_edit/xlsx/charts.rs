//! Drawing relationships are discovered from the selected sheet, never from a user path.
use super::{
    Cell, Package, Scalar, Sheets, escape,
    layout::{self, Edit, append, child, doc},
    patch,
};
use crate::xlsx::charts::{Spec, source};
use roxmltree::Node;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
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
fn reconcile(
    data: &str,
    sheets: &Sheets,
    mode: Mode,
    budget: &mut usize,
) -> Result<Option<String>, String> {
    let document = doc(data)?;
    let supported = simple(&document);
    let mut changes = vec![];
    let mut touched = false;
    let mut lengths = std::collections::HashMap::new();
    // Titles, including axis titles, can reference cells outside any series.
    for f in document.descendants().filter(|n| n.has_tag_name((C, "f"))) {
        let Some(parent) = f.parent() else { continue };
        let raw = f.text().ok_or("empty chart source")?;
        let (sheet, (a, b, last, _)) = match source(raw, "") {
            Ok(v) => v,
            Err(_) if mode == Mode::Check && !supported => continue,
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
        if mode == Mode::Refresh
            && !grid
                .changes
                .range((a + 1, 0)..=(last + 1, u16::MAX))
                .any(|p| p.1 == b)
        {
            continue;
        }
        if !supported {
            if mode == Mode::Refresh {
                return Err("affected complex chart cannot be preserved".into());
            }
            continue;
        }
        touched = true;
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
        if mode == Mode::Check {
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
        } else {
            let mut xml = format!("<c:{tag} xmlns:c=\"{C}\">");
            if num {
                let fmt = cache
                    .and_then(|p| child(p, "formatCode"))
                    .and_then(|n| n.text())
                    .unwrap_or("General");
                write!(xml, "<c:formatCode>{}</c:formatCode>", escape(fmt)?)
                    .map_err(|e| e.to_string())?;
            }
            write!(xml, "<c:ptCount val=\"{}\"/>", values.len())
                .map_err(|e| e.to_string())?;
            for (i, v) in values.iter().enumerate() {
                if let Some(t) = v {
                    write!(
                        xml,
                        "<c:pt idx=\"{i}\"><c:v>{}</c:v></c:pt>",
                        escape(t)?
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            write!(xml, "</c:{tag}>").map_err(|e| e.to_string())?;
            changes.push((
                cache.map_or_else(
                    || f.range().end..f.range().end,
                    |n| n.range(),
                ),
                xml,
            ));
        }
    }
    if mode == Mode::Check || !touched {
        Ok(None)
    } else {
        patch(data, changes).map(Some)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Create,
    Refresh,
    Check,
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
pub(super) fn refresh(
    pkg: &mut Package,
    sheets: &Sheets,
    all: bool,
) -> Result<(), String> {
    let mut budget = 200_000;
    for name in paths(pkg) {
        let data = pkg.part_text(&name)?;
        if let Some(xml) = reconcile(
            &data,
            sheets,
            if all { Mode::Create } else { Mode::Refresh },
            &mut budget,
        )? {
            pkg.update_xlsx(&name, xml)?;
        }
    }
    Ok(())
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
        reconcile(&pkg.part_text(&name)?, sheets, Mode::Check, &mut budget)?;
    }
    Ok(())
}
fn add_rel(
    pkg: &mut Package,
    part: &str,
    kind: &str,
    target: &str,
) -> Result<String, String> {
    let file = rels(part)?;
    let xml = if pkg.has(&file) {
        pkg.part_text(&file)?
    } else {
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#.to_owned()
    };
    // Let OPC allocate the relationship ID, but retain unknown XML verbatim.
    let mut rels = oxml_opc::Relationships::from_xml(xml.as_bytes())
        .map_err(|e| e.to_string())?;
    let id = rels.add(&format!("{REL}/{kind}"), &format!("/{target}"));
    let rel = format!(
        "<Relationship Id=\"{id}\" Type=\"{REL}/{kind}\" Target=\"/{target}\"/>"
    );
    let root = doc(&xml)?;
    pkg.update_xlsx(&file, append(&xml, root.root_element(), &rel)?)?;
    Ok(id)
}
fn add_type(pkg: &mut Package, path: &str, kind: &str) -> Result<(), String> {
    let xml = pkg.part_text("[Content_Types].xml")?;
    let d = doc(&xml)?;
    let part = format!(
        "<Override PartName=\"/{path}\" ContentType=\"application/vnd.openxmlformats-officedocument.drawing{kind}+xml\"/>"
    );
    pkg.update_xlsx(
        "[Content_Types].xml",
        append(&xml, d.root_element(), &part)?,
    )
}
fn unique(pkg: &Package, prefix: &str) -> Result<String, String> {
    (1..=4097)
        .map(|i| format!("xl/{prefix}{i}.xml"))
        .find(|p| !pkg.has(p))
        .ok_or_else(|| "part limit".into())
}
fn render(
    chart: &Spec,
    sheets: &Sheets,
    name: &str,
) -> Result<(String, String), String> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let mut budget = 200_000usize;
    for key in sheets.keys() {
        let ws = book.add_worksheet();
        ws.set_name(key).map_err(|e| e.to_string())?;
        if key == name {
            chart.insert(ws, name)?;
        }
    }
    for reference in
        chart.series.iter().flat_map(|s| [&s.categories, &s.values])
    {
        let (key, (a, b, c, _)) = source(reference, name)?;
        let grid = sheets.get(&key).ok_or("unknown chart sheet")?;
        let ws = book.worksheet_from_name(&key).map_err(|e| e.to_string())?;
        budget = budget
            .checked_sub((c - a + 1) as usize)
            .ok_or("chart budget exceeded")?;
        for r in a..=c {
            let Some(cell) = grid.cells.get(&(r + 1, b)) else {
                continue;
            };
            match cell {
                Cell::Text(t) => ws.write_string(r, b, t.as_ref()),
                Cell::Formula(_, Some(Scalar::Text(t))) => {
                    ws.write_string(r, b, t)
                }
                Cell::Number(n) | Cell::Formula(_, Some(Scalar::Number(n))) => {
                    ws.write_number(r, b, *n)
                }
                Cell::Bool(v) | Cell::Formula(_, Some(Scalar::Bool(v))) => {
                    ws.write_number(r, b, u8::from(*v))
                }
                Cell::Empty | Cell::Formula(_, None) => continue,
            }
            .map_err(|e| e.to_string())?;
        }
    }
    let donor = Package::open(
        &book.save_to_buffer().map_err(|e| e.to_string())?,
        "xlsx",
    )?;
    let xml = donor.part_text("xl/charts/chart1.xml")?;
    reconcile(&xml, sheets, Mode::Check, &mut budget)?;
    Ok((xml, donor.part_text("xl/drawings/drawing1.xml")?))
}
pub(super) fn apply(
    pkg: &mut Package,
    sheets: &Sheets,
    name: &str,
    op: &Edit,
) -> Result<(), String> {
    let part = &sheets[name].part;
    let existing = drawing(pkg, part)?;
    let (id, spec) = match op {
        Edit::AddChart { chart } => (None, Some(chart)),
        Edit::UpdateChart { chart_id, chart } => (Some(chart_id), Some(chart)),
        Edit::RemoveChart { chart_id } => (Some(chart_id), None),
        _ => return Err("invalid chart operation".into()),
    };
    let draw = if let Some(p) = existing {
        p
    } else {
        if id.is_some() {
            return Err("missing or already added drawing".into());
        }
        let path = unique(pkg, "drawings/drawing")?;
        let rid = add_rel(pkg, part, "drawing", &path)?;
        let sheet = pkg.part_text(part)?;
        let link = format!("<drawing xmlns:r=\"{REL}\" r:id=\"{rid}\"/>");
        pkg.update_xlsx(
            part,
            layout::insert_before(
                &sheet,
                &["legacyDrawing", "tableParts", "extLst"],
                link,
            )?,
        )?;
        add_type(pkg, &path, "")?;
        path
    };
    let mut previous = None;
    let (path, rid, shape) = if let Some(id) = id {
        let drawing = pkg.part_text(&draw)?;
        let parsed = doc(&drawing)?;
        let n = parsed
            .descendants()
            .find(|n| {
                n.has_tag_name((C, "chart"))
                    && n.attribute((REL, "id")) == Some(id)
            })
            .ok_or("chart id not on worksheet")?;
        let anchor = standalone_anchor(n)
            .ok_or("grouped or unsupported chart anchor")?;
        let target = pkg.related(&draw, id)?;
        for other in sheets.values() {
            let Some(owner) = self::drawing(pkg, &other.part)? else {
                continue;
            };
            let drawing_xml = pkg.part_text(&owner)?;
            for node in doc(&drawing_xml)?
                .descendants()
                .filter(|node| node.has_tag_name((C, "chart")))
            {
                let key = relation(node)?;
                if (other.part != *part || key != *id)
                    && pkg.related(&owner, &key)? == target
                {
                    return Err("shared chart cannot be replaced".into());
                }
            }
        }
        let content = pkg.part_text(&target)?;
        let chart_doc = doc(&content)?;
        if !simple(&chart_doc)
            || pkg.has(&rels(&target)?)
            || chart_doc
                .descendants()
                .any(|node| node.has_tag_name("extLst"))
        {
            return Err("complex chart cannot be replaced".into());
        }
        let shape = anchor
            .descendants()
            .find(|n| n.has_tag_name("cNvPr"))
            .and_then(|n| n.attribute("id"))
            .ok_or("missing chart shape")?
            .to_owned();
        let span = anchor.range();
        if spec.is_none() {
            pkg.update_xlsx(
                &draw,
                patch(&drawing, vec![(span, String::new())])?,
            )?;
            for (file, key, value) in [
                (rels(&draw)?, "Id", id.clone()),
                (
                    "[Content_Types].xml".into(),
                    "PartName",
                    format!("/{target}"),
                ),
            ] {
                let text = pkg.part_text(&file)?;
                let parsed = doc(&text)?;
                let item = parsed
                    .descendants()
                    .find(|n| n.attribute(key) == Some(value.as_str()))
                    .ok_or("missing chart part link")?;
                pkg.update_xlsx(
                    &file,
                    patch(&text, vec![(item.range(), String::new())])?,
                )?;
            }
            return pkg.remove_chart(&target);
        }
        previous = Some(span);
        (target, id.clone(), shape)
    } else {
        let target = unique(pkg, "charts/chart")?;
        let rid = add_rel(pkg, &draw, "chart", &target)?;
        add_type(pkg, &target, "ml.chart")?;
        let next = if pkg.has(&draw) {
            let t = pkg.part_text(&draw)?;
            doc(&t)?
                .descendants()
                .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or("drawing id overflow")?
        } else {
            1
        };
        (target, rid, next.to_string())
    };
    let (xml, template) = render(spec.ok_or("missing chart")?, sheets, name)?;
    pkg.update_xlsx(&path, xml)?;
    let template = template
        .replace("r:id=\"rId1\"", &format!("r:id=\"{}\"", escape(&rid)?))
        .replace(
            "id=\"2\" name=\"Chart 1\"",
            &format!(
                "id=\"{}\" name=\"Chart {}\"",
                escape(&shape)?,
                escape(&shape)?
            ),
        );
    let output = if pkg.has(&draw) {
        let old = pkg.part_text(&draw)?;
        let source = doc(&template)?;
        let anchor = source
            .root_element()
            .children()
            .find(Node::is_element)
            .ok_or("empty drawing")?;
        let fragment=template[anchor.range()].replacen("<xdr:twoCellAnchor","<xdr:twoCellAnchor xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"",1);
        if let Some(span) = previous {
            patch(&old, vec![(span, fragment)])?
        } else {
            append(&old, doc(&old)?.root_element(), &fragment)?
        }
    } else {
        template
    };
    pkg.update_xlsx(&draw, output)
}
