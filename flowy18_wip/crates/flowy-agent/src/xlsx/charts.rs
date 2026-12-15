//! Native charts use bounded, contiguous source columns, never literal series data.
use super::layout::{Rect, address, rect, rgb};
use rust_xlsxwriter::{
    Chart, ChartDataLabel, ChartLine, ChartSolidFill, ChartType, Color,
    Worksheet,
};
use serde::Deserialize;

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub kind: String,
    pub at: String,
    pub title: Option<String>,
    pub legend: Option<bool>,
    pub labels: Option<bool>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub series: Vec<Series>,
}
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Series {
    pub name: Option<String>,
    pub categories: String,
    pub values: String,
    pub color: Option<String>,
}
pub fn source<'a>(
    s: &'a str,
    default: &'a str,
) -> Result<(String, Rect), String> {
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
impl Spec {
    pub(crate) fn insert(
        &self,
        ws: &mut Worksheet,
        default: &str,
    ) -> Result<(), String> {
        let kind = match self.kind.as_str() {
            "column" => ChartType::Column,
            "line" => ChartType::Line,
            "pie" if self.series.len() == 1 => ChartType::Pie,
            _ => return Err("use column, line or single-series pie".into()),
        };
        if self.series.is_empty() || self.series.len() > 16 {
            return Err("require 1..16 series".into());
        }
        let mut chart = Chart::new(kind);
        if let Some(title) = &self.title {
            if title.starts_with('=') || title.len() > 512 {
                return Err("literal chart title required".into());
            }
            chart.title().set_name(title.as_str());
        }
        if self.legend == Some(false) {
            chart.legend().set_hidden();
        }
        let (width, height) =
            (self.width.unwrap_or(480), self.height.unwrap_or(288));
        if !(80..=4096).contains(&width) || !(80..=4096).contains(&height) {
            return Err("invalid chart dimensions".into());
        }
        chart.set_width(width).set_height(height);
        for series in &self.series {
            let (cats, (first, left, last, right)) =
                source(&series.categories, default)?;
            let (vals, (start, col, end, end_col)) =
                source(&series.values, default)?;
            if last - first != end - start {
                return Err("category/value length mismatch".into());
            }
            let row = chart.add_series();
            row.set_categories((cats.as_str(), first, left, last, right))
                .set_values((vals.as_str(), start, col, end, end_col));
            if let Some(name) = &series.name {
                if name.starts_with('=') || name.len() > 255 {
                    return Err("literal series name required".into());
                }
                row.set_name(name.as_str());
            }
            if self.labels == Some(true) {
                row.set_data_label(ChartDataLabel::new().show_value());
            }
            if let Some(color) = &series.color {
                let color = Color::RGB(rgb(color)?);
                if self.kind == "line" {
                    row.set_format(ChartLine::new().set_color(color));
                } else {
                    row.set_format(ChartSolidFill::new().set_color(color));
                }
            }
        }
        let (r, c) = address(&self.at)?;
        if r > 1_000_000 {
            return Err("chart position exceeds limit".into());
        }
        ws.insert_chart(r, c, &chart).map_err(|e| e.to_string())?;
        Ok(())
    }
}
