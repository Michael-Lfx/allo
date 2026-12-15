//! Minimal OOXML edits. Clone shared style records before changing cell references.
use super::{Cell, Package, Sheet, area, contains, escape, patch, position};
use crate::xlsx::layout::{Conditional, Style, rgb};
use roxmltree::{Document, Node};
use serde::Deserialize;
use std::fmt::Write as _;

pub(super) fn doc(xml: &str) -> Result<Document<'_>, String> {
    Document::parse(xml).map_err(|e| e.to_string())
}
pub(super) fn child<'a, 'b>(
    n: Node<'a, 'b>,
    tag: &str,
) -> Option<Node<'a, 'b>> {
    n.children().find(|c| c.has_tag_name(tag))
}
pub(super) fn attr(
    xml: &str,
    n: Node<'_, '_>,
    key: &str,
    value: &str,
) -> Result<String, String> {
    let mut text = xml[n.range()].to_owned();
    let tag = format!("{key}=\"{}\"", escape(value)?);
    if let Some(a) = n.attribute_node(key) {
        let r = a.range();
        text.replace_range(
            r.start - n.range().start..r.end - n.range().start,
            &tag,
        );
    } else {
        let i = text
            .find([' ', '/', '>', '\n', '\t', '\r'])
            .ok_or("invalid XML")?;
        text.insert_str(i, &format!(" {tag}"));
    }
    Ok(text)
}
pub(super) fn append(
    xml: &str,
    n: Node<'_, '_>,
    value: &str,
) -> Result<String, String> {
    let mut text = xml[n.range()].to_owned();
    if text.ends_with("/>") {
        text.truncate(text.len() - 2);
        write!(text, ">{value}</{}>", n.tag_name().name())
            .map_err(|e| e.to_string())?;
    } else {
        let i = text.rfind("</").ok_or("missing end tag")?;
        text.insert_str(i, value);
    }
    Ok(text)
}
fn set_attr(xml: &str, key: &str, value: &str) -> Result<String, String> {
    let d = doc(xml)?;
    attr(xml, d.root_element(), key, value)
}
fn replace_child(
    xml: &str,
    tag: &str,
    fragment: &str,
) -> Result<String, String> {
    let d = doc(xml)?;
    let root = d.root_element();
    if let Some(c) = child(root, tag) {
        patch(xml, vec![(c.range(), fragment.into())])
    } else {
        append(xml, root, fragment)
    }
}
fn record(xml: &str, group: &str, id: usize) -> Result<String, String> {
    let d = doc(xml)?;
    let g = child(d.root_element(), group).ok_or("missing style group")?;
    let n = g
        .children()
        .filter(Node::is_element)
        .nth(id)
        .ok_or("invalid style reference")?;
    Ok(xml[n.range()].to_owned())
}
fn extend(xml: &mut String, group: &str, item: &str) -> Result<usize, String> {
    let d = doc(xml)?;
    let root = d.root_element();
    if let Some(g) = child(root, group) {
        let mut records = g.children().filter(Node::is_element);
        let count = records.clone().count();
        if let Some(id) = records.position(|n| &xml[n.range()] == item) {
            return Ok(id);
        }
        if count >= 64000 {
            return Err("style budget exceeded".into());
        }
        // Keep inherited namespace bindings when updating Excel's x14ac:knownFonts.
        let updated = attr(xml, g, "count", &(count + 1).to_string())?;
        let next = patch(xml, vec![(g.range(), updated)])?;
        let parsed = doc(&next)?;
        let group_node =
            child(parsed.root_element(), group).ok_or("missing style group")?;
        let added = append(&next, group_node, item)?;
        *xml = patch(&next, vec![(group_node.range(), added)])?;
        Ok(count)
    } else {
        let item = format!(r#"<{group} count="1">{item}</{group}>"#);
        *xml = insert_before(
            xml,
            if group == "numFmts" {
                &[]
            } else {
                &["tableStyles", "colors", "extLst"]
            },
            item,
        )?;
        Ok(0)
    }
}
fn number_format(xml: &mut String, code: &str) -> Result<u32, String> {
    let d = doc(xml)?;
    // Only reuse locale-independent builtins, never a workbook override.
    let builtin = match code {
        "General" => Some(0),
        "0" => Some(1),
        "0.00" => Some(2),
        "#,##0" => Some(3),
        "#,##0.00" => Some(4),
        "0%" => Some(9),
        "0.00%" => Some(10),
        "0.00E+00" => Some(11),
        "@" => Some(49),
        _ => None,
    };
    let ids = |n: Node<'_, '_>| n.attribute("numFmtId")?.parse::<u32>().ok();
    if let Some(builtin) = builtin
        && !d
            .descendants()
            .any(|n| n.has_tag_name("numFmt") && ids(n) == Some(builtin))
    {
        return Ok(builtin);
    }
    if let Some(id) = child(d.root_element(), "numFmts")
        .into_iter()
        .flat_map(|g| g.children())
        .find(|n| {
            n.has_tag_name("numFmt") && n.attribute("formatCode") == Some(code)
        })
        .and_then(ids)
        .filter(|id| (164..=65534).contains(id))
    {
        return Ok(id);
    }
    let highest = d.descendants().filter_map(ids).max().unwrap_or(0).max(163);
    if highest >= 65534 {
        return Err("number format budget exceeded".into());
    }
    let id = highest + 1;
    extend(
        xml,
        "numFmts",
        &format!(
            r#"<numFmt numFmtId="{id}" formatCode="{}"/>"#,
            escape(code)?
        ),
    )?;
    Ok(id)
}
fn styled(xml: &mut String, id: usize, style: &Style) -> Result<usize, String> {
    let mut xf = record(xml, "cellXfs", id)?;
    if style.bold.is_some()
        || style.italic.is_some()
        || style.font.is_some()
        || style.size.is_some()
        || style.color.is_some()
    {
        let font_id = doc(&xf)?
            .root_element()
            .attribute("fontId")
            .unwrap_or("0")
            .parse()
            .map_err(|_| "invalid font id")?;
        let mut font = record(xml, "fonts", font_id)?;
        for (tag, val) in [
            ("b", style.bold.map(u8::from).map(|v| v.to_string())),
            ("i", style.italic.map(u8::from).map(|v| v.to_string())),
            ("name", style.font.clone()),
            ("sz", style.size.map(|v| v.to_string())),
            (
                "color",
                style
                    .color
                    .as_deref()
                    .map(rgb)
                    .transpose()?
                    .map(|c| format!("FF{c:06X}")),
            ),
        ] {
            if let Some(v) = val {
                let key = if tag == "color" { "rgb" } else { "val" };
                font = replace_child(
                    &font,
                    tag,
                    &format!(r#"<{tag} {key}="{}"/>"#, escape(&v)?),
                )?;
            }
        }
        xf =
            set_attr(&xf, "fontId", &extend(xml, "fonts", &font)?.to_string())?;
        xf = set_attr(&xf, "applyFont", "1")?;
    }
    if let Some(c) = &style.background {
        let fill = format!(
            "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FF{:06X}\"/><bgColor indexed=\"64\"/></patternFill></fill>",
            rgb(c)?
        );
        xf =
            set_attr(&xf, "fillId", &extend(xml, "fills", &fill)?.to_string())?;
        xf = set_attr(&xf, "applyFill", "1")?;
    }
    if let Some(b) = style.border {
        let id = if b {
            extend(
                xml,
                "borders",
                r#"<border><left style="thin"/><right style="thin"/><top style="thin"/><bottom style="thin"/><diagonal/></border>"#,
            )?
        } else {
            0
        };
        xf = set_attr(&xf, "borderId", &id.to_string())?;
        xf = set_attr(&xf, "applyBorder", "1")?;
    }
    if let Some(code) = &style.num_format {
        let id = number_format(xml, code)?;
        xf = set_attr(&xf, "numFmtId", &id.to_string())?;
        xf = set_attr(&xf, "applyNumberFormat", "1")?;
    }
    if style.wrap.is_some() || style.align.is_some() || style.vertical.is_some()
    {
        let mut alignment = child(doc(&xf)?.root_element(), "alignment")
            .map_or_else(
                || "<alignment/>".into(),
                |n| xf[n.range()].to_owned(),
            );
        for (k, value) in [
            ("horizontal", style.align.clone()),
            ("vertical", style.vertical.clone()),
            ("wrapText", style.wrap.map(|b| u8::from(b).to_string())),
        ] {
            if let Some(v) = value {
                alignment = set_attr(&alignment, k, &v)?;
            }
        }
        xf = replace_child(&xf, "alignment", &alignment)?;
        xf = set_attr(&xf, "applyAlignment", "1")?;
    }
    extend(xml, "cellXfs", &xf)
}
pub(super) fn insert_before(
    xml: &str,
    after: &[&str],
    value: String,
) -> Result<String, String> {
    let d = doc(xml)?;
    let pos = d
        .root_element()
        .children()
        .find(|n| {
            n.is_element()
                && (after.is_empty() || after.contains(&n.tag_name().name()))
        })
        .map_or_else(|| xml.rfind("</").unwrap_or(0), |n| n.range().start);
    patch(xml, vec![(pos..pos, value)])
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Edit {
    SetStyle {
        range: String,
        style: Style,
    },
    SetRowHeight {
        row: u32,
        height: f64,
    },
    SetColumnWidth {
        column: String,
        width: f64,
    },
    MergeCells {
        range: String,
    },
    UnmergeCells {
        range: String,
    },
    SetFreezePanes {
        rows: u32,
        columns: u16,
    },
    SetConditionalFormat {
        rule: Conditional,
    },
    AddChart {
        chart: crate::xlsx::charts::Spec,
    },
    UpdateChart {
        chart_id: String,
        chart: crate::xlsx::charts::Spec,
    },
    RemoveChart {
        chart_id: String,
    },
}
const fn overlaps((a, b): super::Area, (c, d): super::Area) -> bool {
    a.0 <= d.0 && b.0 >= c.0 && a.1 <= d.1 && b.1 >= c.1
}
pub(super) fn apply(
    pkg: &mut Package,
    s: &Sheet,
    op: &Edit,
) -> Result<(), String> {
    let xml = pkg.part_text(&s.part)?;
    let d = doc(&xml)?;
    let root = d.root_element();
    let changed = match op {
        Edit::SetStyle { range, style } => {
            let bounds = area(range)?;
            style.apply(rust_xlsxwriter::Format::new())?;
            let mut styles = pkg.part_text("xl/styles.xml")?;
            let mut mapping = std::collections::BTreeMap::new();
            let mut edits = vec![];
            for n in child(root, "sheetData")
                .ok_or("no data")?
                .descendants()
                .filter(|n| n.has_tag_name("c"))
            {
                let p =
                    position(n.attribute("r").ok_or("cell without address")?)?;
                if !contains(bounds, p) {
                    continue;
                }
                let id: usize = n
                    .attribute("s")
                    .unwrap_or("0")
                    .parse()
                    .map_err(|_| "invalid style")?;
                if mapping.len() >= 256 {
                    return Err("too many distinct source styles".into());
                }
                let new = if let Some(i) = mapping.get(&id) {
                    *i
                } else {
                    let i = styled(&mut styles, id, style)?;
                    mapping.insert(id, i);
                    i
                };
                edits.push((n.range(), attr(&xml, n, "s", &new.to_string())?));
            }
            if edits.is_empty() {
                return Err("style range has no cells".into());
            }
            pkg.update_xlsx("xl/styles.xml", styles)?;
            patch(&xml, edits)?
        }
        Edit::SetRowHeight { row, height } => {
            if !(1.0..=409.).contains(height) {
                return Err("invalid height".into());
            }
            let row = d
                .descendants()
                .find(|n| {
                    n.has_tag_name("row")
                        && n.attribute("r") == Some(&row.to_string())
                })
                .ok_or("missing row")?;
            let text = set_attr(
                &attr(&xml, row, "ht", &height.to_string())?,
                "customHeight",
                "1",
            )?;
            patch(&xml, vec![(row.range(), text)])?
        }
        Edit::SetColumnWidth { column, width } => {
            if !(0.1..=255.).contains(width) {
                return Err("invalid width".into());
            }
            let c = position(&format!("{column}1"))?.1 + 1;
            let new = format!(
                "<col min=\"{c}\" max=\"{c}\" width=\"{width}\" customWidth=\"1\"/>"
            );
            if let Some(cols) = child(root, "cols") {
                let mut result = String::new();
                let mut done = false;
                for n in cols.children().filter(Node::is_element) {
                    let num = |key| {
                        n.attribute(key)
                            .and_then(|v| v.parse::<u16>().ok())
                            .ok_or("bad column")
                    };
                    let (min, max) = (num("min")?, num("max")?);
                    if !done && c < min {
                        result.push_str(&new);
                        done = true;
                    }
                    if (min..=max).contains(&c) {
                        for (first, last) in
                            [(min, c - 1), (c, c), (c + 1, max)]
                        {
                            if first > last {
                                continue;
                            }
                            let mut col =
                                attr(&xml, n, "min", &first.to_string())?;
                            col = set_attr(&col, "max", &last.to_string())?;
                            if first == c {
                                col = set_attr(
                                    &col,
                                    "width",
                                    &width.to_string(),
                                )?;
                                col = set_attr(&col, "customWidth", "1")?;
                            }
                            result.push_str(&col);
                        }
                        done = true;
                    } else {
                        result.push_str(&xml[n.range()]);
                    }
                }
                if !done {
                    result.push_str(&new);
                }
                patch(
                    &xml,
                    vec![(cols.range(), format!("<cols>{result}</cols>"))],
                )?
            } else {
                insert_before(
                    &xml,
                    &["sheetData"],
                    format!("<cols>{new}</cols>"),
                )?
            }
        }
        Edit::MergeCells { range } | Edit::UnmergeCells { range } => {
            let target = area(range)?;
            let mut ranges = vec![];
            let mut found = false;
            for n in root.descendants().filter(|n| n.has_tag_name("mergeCell"))
            {
                let other =
                    area(n.attribute("ref").ok_or("missing merge ref")?)?;
                if other == target {
                    found = true;
                    continue;
                }
                if overlaps(target, other) {
                    return Err("merge overlap".into());
                }
                ranges.push(xml[n.range()].to_owned());
            }
            if matches!(op, Edit::MergeCells { .. }) {
                if found
                    || target.0 == target.1
                    || s.cells.iter().any(|(&p, v)| {
                        p != target.0
                            && contains(target, p)
                            && !matches!(v, Cell::Empty)
                    })
                {
                    return Err("duplicate merge or would hide data".into());
                }
                ranges.push(format!("<mergeCell ref=\"{}\"/>", escape(range)?));
            } else if !found {
                return Err("merge not found".into());
            }
            let value = if ranges.is_empty() {
                String::new()
            } else {
                format!(
                    "<mergeCells count=\"{}\">{}</mergeCells>",
                    ranges.len(),
                    ranges.concat()
                )
            };
            if let Some(m) = child(root, "mergeCells") {
                patch(&xml, vec![(m.range(), value)])?
            } else {
                insert_before(
                    &xml,
                    &[
                        "phoneticPr",
                        "conditionalFormatting",
                        "dataValidations",
                        "hyperlinks",
                        "printOptions",
                        "pageMargins",
                        "drawing",
                        "extLst",
                    ],
                    value,
                )?
            }
        }
        Edit::SetFreezePanes { rows, columns } => {
            if *rows >= 1_048_576 || *columns >= 512 {
                return Err("invalid pane".into());
            }
            let v = d
                .descendants()
                .find(|n| n.has_tag_name("sheetView"))
                .ok_or("missing sheet view")?;
            let mut text = xml[v.range()].to_owned();
            for node in v.children().rev().filter(|n| {
                n.has_tag_name("pane") || n.has_tag_name("selection")
            }) {
                let start = node.range().start - v.range().start;
                text.replace_range(start..start + node.range().len(), "");
            }
            if *rows > 0 || *columns > 0 {
                let corner = super::address((*rows + 1, *columns));
                let pane = match (*rows, *columns) {
                    (0, _) => "topRight",
                    (_, 0) => "bottomLeft",
                    _ => "bottomRight",
                };
                let val = format!(
                    "<pane xSplit=\"{columns}\" ySplit=\"{rows}\" topLeftCell=\"{corner}\" activePane=\"{pane}\" state=\"frozen\"/>"
                );
                text = append(&text, doc(&text)?.root_element(), &val)?;
            }
            patch(&xml, vec![(v.range(), text)])?
        }
        Edit::SetConditionalFormat { rule } => {
            area(&rule.range)?;
            let priority = 1 + d
                .descendants()
                .filter_map(|n| n.attribute("priority")?.parse::<u16>().ok())
                .max()
                .unwrap_or(0) as u32;
            let color = rule.color()?;
            let cf = match rule.kind.as_str() {
                "cell" => {
                    let (_, op, n) = rule.comparison()?;
                    let mut styles = pkg.part_text("xl/styles.xml")?;
                    let fill = format!(r#"<dxf><fill><patternFill><bgColor rgb="FF{color:06X}"/></patternFill></fill></dxf>"#);
                    let id = extend(&mut styles, "dxfs", &fill)?;
                    pkg.update_xlsx("xl/styles.xml", styles)?;
                    format!(r#"type="cellIs" operator="{op}" dxfId="{id}"><formula>{n}</formula>"#)
                }
                "data_bar" => format!(r#"type="dataBar"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF{color:06X}"/></dataBar>"#),
                "color_scale" => r#"type="colorScale"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFF8696B"/><color rgb="FF63BE7B"/></colorScale>"#.into(),
                _ => return Err("unsupported rule".into()),
            };
            insert_before(
                &xml,
                &[
                    "dataValidations",
                    "hyperlinks",
                    "printOptions",
                    "pageMargins",
                    "drawing",
                    "extLst",
                ],
                format!(
                    "<conditionalFormatting sqref=\"{}\"><cfRule priority=\"{priority}\" {cf}</cfRule></conditionalFormatting>",
                    escape(&rule.range)?
                ),
            )?
        }
        _ => return Err("use chart editor".into()),
    };
    pkg.update_xlsx(&s.part, changed)
}

/// Table ranges and pivot sources are only preserved if the post-recalc change set is disjoint.
pub(super) fn guard_objects(
    pkg: &Package,
    sheets: &super::Sheets,
    ops: &[(&str, Edit)],
) -> Result<(), String> {
    let data_changed = sheets.values().any(|s| !s.changes.is_empty());
    let altered = |name: &str, range: &str| -> Result<bool, String> {
        let range = area(&range.replace('$', ""))?;
        let sheet = sheets.get(name).ok_or("unknown object sheet")?;
        if sheet.changes.iter().any(|p| contains(range, *p)) {
            return Ok(true);
        }
        for (key, op) in ops {
            if *key != name {
                continue;
            }
            if let Edit::MergeCells { range: raw }
            | Edit::UnmergeCells { range: raw } = op
            {
                let other = area(raw)?;
                if overlaps(range, other) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };
    for (name, sheet) in sheets {
        let xml = pkg.part_text(&sheet.part)?;
        let d = doc(&xml)?;
        for n in d.descendants().filter(Node::is_element) {
            match n.tag_name().name() {
                "tablePart" | "pivotTablePart" => {
                    let id = n
                        .attributes()
                        .find(|a| a.name() == "id")
                        .ok_or("object relationship missing")?;
                    let path = pkg.related(&sheet.part, id.value())?;
                    let obj = pkg.part_text(&path)?;
                    let part = doc(&obj)?;
                    let range = part
                        .descendants()
                        .find_map(|n| n.attribute("ref"))
                        .ok_or("unproven object range")?;
                    if altered(name, range)? {
                        return Err(format!("affected {path} {range}"));
                    }
                }
                "dataValidation" if !sheet.changes.is_empty() => {
                    for range in n
                        .attribute("sqref")
                        .ok_or("unsupported validation")?
                        .split_whitespace()
                    {
                        if altered(name, range)? {
                            return Err(format!("affected validation {range}"));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for name in pkg.names() {
        if name.starts_with("xl/pivotCache/pivotCacheDefinition")
            && data_changed
        {
            let xml = pkg.part_text(name)?;
            let d = doc(&xml)?;
            let src = d
                .descendants()
                .find(|n| n.has_tag_name("worksheetSource"))
                .ok_or("unresolved pivot source")?;
            if altered(
                src.attribute("sheet").ok_or("missing pivot sheet")?,
                src.attribute("ref").ok_or("unresolved pivot range")?,
            )? {
                return Err(format!("affected {name}"));
            }
        }
        if data_changed
            && (name.starts_with("xl/queryTables/")
                || name.starts_with("xl/externalLinks/"))
        {
            return Err(format!("cannot prove independence of {name}"));
        }
    }
    Ok(())
}

pub(super) fn describe(
    pkg: &Package,
) -> Result<Vec<serde_json::Value>, String> {
    if !pkg.has("xl/styles.xml") {
        return Ok(vec![]);
    }
    let text = pkg.part_text("xl/styles.xml")?;
    let d = doc(&text)?;
    let Some(group) = child(d.root_element(), "cellXfs") else {
        return Ok(vec![]);
    };
    Ok(group.children().filter(Node::is_element).take(64).enumerate().map(|(id,xf)|serde_json::json!({
 "style_id":id,"font":xf.attribute("fontId"),"fill":xf.attribute("fillId"),"border":xf.attribute("borderId"),
 "number_format":xf.attribute("numFmtId"),"alignment":child(xf,"alignment").and_then(|n|n.attribute("horizontal"))
 })).collect())
}
