//! Bounded worksheet presentation independent of the formula grid.
use super::schema::{Cell, SheetModel};
use crate::verify::ooxml_spreadsheet_checks::parse_cell_coords;
use rust_xlsxwriter::{
    Color, ConditionalFormat3ColorScale, ConditionalFormatCell,
    ConditionalFormatCellRule as Rule, ConditionalFormatDataBar, Format,
    FormatAlign, FormatBorder, Worksheet,
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    pub font: Option<String>,
    pub size: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub color: Option<String>,
    pub background: Option<String>,
    pub border: Option<bool>,
    pub align: Option<String>,
    pub vertical: Option<String>,
    pub wrap: Option<bool>,
    pub num_format: Option<String>,
}
pub fn rgb(s: &str) -> Result<u32, String> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected #RRGGBB".into());
    }
    u32::from_str_radix(s, 16).map_err(|e| e.to_string())
}
impl Style {
    pub(crate) fn apply(&self, mut f: Format) -> Result<Format, String> {
        if let Some(s) = &self.font {
            if s.trim().is_empty() || s.len() > 120 {
                return Err("invalid font".into());
            }
            f = f.set_font_name(s);
        }
        if let Some(size) = self.size {
            if !(1.0..=409.0).contains(&size) {
                return Err("invalid font size".into());
            }
            f = f.set_font_size(size);
        }
        if let Some(s) = &self.color {
            f = f.set_font_color(Color::RGB(rgb(s)?));
        }
        if let Some(s) = &self.background {
            f = f.set_background_color(Color::RGB(rgb(s)?));
        }
        if let Some(s) = &self.num_format {
            if s.is_empty() || s.len() > 255 {
                return Err("invalid number format".into());
            }
            f = f.set_num_format(s);
        }
        if let Some(b) = self.bold {
            f = if b { f.set_bold() } else { f.unset_bold() }
        }
        if let Some(b) = self.italic {
            f = if b { f.set_italic() } else { f.unset_italic() }
        }
        if let Some(b) = self.wrap {
            f = if b {
                f.set_text_wrap()
            } else {
                f.unset_text_wrap()
            }
        }
        if let Some(b) = self.border {
            f = f.set_border(if b {
                FormatBorder::Thin
            } else {
                FormatBorder::None
            });
        }
        if let Some(s) = self.align.as_deref() {
            f = f.set_align(match s {
                "left" => FormatAlign::Left,
                "center" => FormatAlign::Center,
                "right" => FormatAlign::Right,
                _ => return Err("invalid alignment".into()),
            });
        }
        if let Some(s) = self.vertical.as_deref() {
            f = f.set_align(match s {
                "top" => FormatAlign::Top,
                "center" => FormatAlign::VerticalCenter,
                "bottom" => FormatAlign::Bottom,
                _ => return Err("invalid vertical alignment".into()),
            });
        }
        Ok(f)
    }
}
pub type Rect = (u32, u16, u32, u16);
pub fn address(s: &str) -> Result<(u32, u16), String> {
    let (c, r) =
        parse_cell_coords(s).ok_or_else(|| format!("invalid address {s}"))?;
    if c >= 512 {
        return Err("column exceeds limit".into());
    }
    Ok((r - 1, c as u16))
}
pub fn rect(raw: &str) -> Result<Rect, String> {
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
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignment {
    range: String,
    style: String,
}
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Conditional {
    pub range: String,
    pub kind: String,
    pub operator: Option<String>,
    pub value: Option<f64>,
    pub color: Option<String>,
}
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Layout {
    pub freeze_columns: u16,
    pub autofit: bool,
    pub row_heights: BTreeMap<u32, f64>,
    pub default_style: Option<String>,
    pub row_styles: BTreeMap<u32, String>,
    pub ranges: Vec<Assignment>,
    pub merges: Vec<String>,
    pub conditional_formats: Vec<Conditional>,
    pub charts: Vec<super::charts::Spec>,
}
pub(super) struct Palette<'a> {
    named: &'a BTreeMap<String, Style>,
    by_cell: BTreeMap<(u32, u16), Vec<&'a str>>,
}
impl<'a> Palette<'a> {
    pub fn new(
        sheet: &'a SheetModel,
        named: &'a BTreeMap<String, Style>,
    ) -> Result<Self, String> {
        let mut out = Self {
            named,
            by_cell: BTreeMap::new(),
        };
        let mut remaining = 100_000usize;
        for single in [false, true] {
            for a in &sheet.layout.ranges {
                let (r, c, y, x) = rect(&a.range)?;
                if (r == y && c == x) != single {
                    continue;
                }
                if y > sheet.rows.len() as u32
                    + u32::from(sheet.total_row.is_some())
                    || usize::from(x) >= sheet.columns.len()
                {
                    return Err("style outside used range".into());
                }
                for i in r..=y {
                    for j in c..=x {
                        remaining = remaining
                            .checked_sub(1)
                            .ok_or("style budget exceeded")?;
                        out.by_cell.entry((i, j)).or_default().push(&a.style);
                    }
                }
            }
        }
        Ok(out)
    }
    pub fn format(
        &self,
        sheet: &SheetModel,
        r: u32,
        c: u16,
        mut f: Format,
    ) -> Result<Format, String> {
        for name in [
            sheet.layout.default_style.as_deref(),
            sheet.columns[usize::from(c)].style.as_deref(),
            sheet.layout.row_styles.get(&(r + 1)).map(String::as_str),
        ]
        .into_iter()
        .flatten()
        .chain(self.by_cell.get(&(r, c)).into_iter().flatten().copied())
        {
            f = self
                .named
                .get(name)
                .ok_or_else(|| format!("unknown style {name}"))?
                .apply(f)?;
        }
        Ok(f)
    }
}
impl Conditional {
    pub(crate) fn color(&self) -> Result<u32, String> {
        rgb(self.color.as_deref().unwrap_or("#FFCCCC"))
    }
    pub(crate) fn comparison(
        &self,
    ) -> Result<(Rule<f64>, &'static str, f64), String> {
        let n = self.value.ok_or("missing threshold")?;
        let (rule, op) = match self.operator.as_deref() {
            Some(">") => (Rule::GreaterThan(n), "greaterThan"),
            Some("<") => (Rule::LessThan(n), "lessThan"),
            Some(">=") => (Rule::GreaterThanOrEqualTo(n), "greaterThanOrEqual"),
            Some("<=") => (Rule::LessThanOrEqualTo(n), "lessThanOrEqual"),
            Some("=") => (Rule::EqualTo(n), "equal"),
            Some("<>") => (Rule::NotEqualTo(n), "notEqual"),
            _ => return Err("invalid comparison".into()),
        };
        Ok((rule, op, n))
    }
}
pub(super) fn decorate(
    ws: &mut Worksheet,
    sheet: &SheetModel,
) -> Result<(), String> {
    let layout = &sheet.layout;
    let err = |e: rust_xlsxwriter::XlsxError| e.to_string();
    if layout.autofit {
        ws.autofit();
        for (i, bottom) in sheet.columns.iter().enumerate() {
            if let Some(w) = bottom.width {
                ws.set_column_width(i as u16, w).map_err(err)?;
            }
        }
    }
    for (&row, &h) in &layout.row_heights {
        if row == 0 || row > 1_048_576 || !(1.0..=409.).contains(&h) {
            return Err("invalid row height".into());
        }
        ws.set_row_height(row - 1, h).map_err(err)?;
    }
    if layout.freeze_columns > 512
        || layout.charts.len() > 32
        || layout.conditional_formats.len() > 256
    {
        return Err("layout exceeds budget".into());
    }
    ws.set_freeze_panes(sheet.freeze_rows, layout.freeze_columns)
        .map_err(err)?;
    for cf in &layout.conditional_formats {
        let (top, left, bottom, right) = rect(&cf.range)?;
        match cf.kind.as_str() {
            "color_scale" => ws.add_conditional_format(
                top,
                left,
                bottom,
                right,
                &ConditionalFormat3ColorScale::new(),
            ),
            "data_bar" => ws.add_conditional_format(
                top,
                left,
                bottom,
                right,
                &ConditionalFormatDataBar::new(),
            ),
            "cell" => ws.add_conditional_format(
                top,
                left,
                bottom,
                right,
                &ConditionalFormatCell::new()
                    .set_rule(cf.comparison()?.0)
                    .set_format(
                        Format::new()
                            .set_background_color(Color::RGB(cf.color()?)),
                    ),
            ),
            _ => return Err("unknown conditional format".into()),
        }
        .map_err(err)?;
    }
    for chart in &layout.charts {
        chart.insert(ws, &sheet.name)?;
    }
    Ok(())
}
pub(super) fn merge(
    ws: &mut Worksheet,
    sheet: &SheetModel,
) -> Result<(), String> {
    let mut occupied = std::collections::BTreeSet::new();
    for range in &sheet.layout.merges {
        let (top, left, bottom, right) = rect(range)?;
        if (top, left) == (bottom, right)
            || usize::from(right) >= sheet.columns.len()
            || bottom
                > sheet.rows.len() as u32 + u32::from(sheet.total_row.is_some())
            || top == 0
        {
            return Err(
                "invalid merge; use top data row, not the header".into()
            );
        }
        for r in top..=bottom {
            for col in left..=right {
                if occupied.len() >= 100_000 || !occupied.insert((r, col)) {
                    return Err("overlapping or excessive merge".into());
                }
                let row = sheet
                    .rows
                    .get((r - 1) as usize)
                    .or(sheet.total_row.as_ref());
                if (r, col) != (top, left)
                    && row
                        .and_then(|v| v.get(usize::from(col)))
                        .is_some_and(|bottom| !matches!(bottom, Cell::Blank))
                {
                    return Err("merge would hide data".into());
                }
            }
        }
        ws.merge_range(top, left, bottom, right, "", &Format::new())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
