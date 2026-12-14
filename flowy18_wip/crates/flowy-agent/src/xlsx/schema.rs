//! `create_xlsx` argument schema. Only `{ "formula": "..." }` is a formula.

use rust_xlsxwriter::{
    ExcelDateTime,
    utility::{cell_range, check_sheet_name},
};
use serde::Deserialize;
use serde_json::Value;

use crate::office_write::reject_disallowed_xml_text;

pub(super) const MAX_SHEETS: usize = 32;
pub(super) const MAX_COLUMNS: usize = 512;
pub(super) const MAX_EXPANDED_CELLS: usize = 100_000;
pub(super) const MAX_FORMULAS: usize = 1_024;
pub(super) const MAX_ANCHORS: usize = 128;
const MAX_TEXT_BYTES: usize = 512 * 1024;
const MAX_STRING_CHARS: usize = 32_767;
const MAX_NUMBER: f64 = 1e15;

#[derive(Debug)]
pub(super) struct WorkbookModel {
    pub sheets: Vec<SheetModel>,
}

#[derive(Debug)]
pub(super) struct SheetModel {
    pub name: String,
    pub columns: Vec<ColumnModel>,
    pub rows: Vec<Vec<Cell>>,
    pub total_row: Option<Vec<Cell>>,
    pub freeze_rows: u32,
    pub auto_filter: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ColumnModel {
    #[serde(alias = "title")]
    pub header: String,
    #[serde(default)]
    pub format: ColumnFormat,
    pub width: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ColumnFormat {
    #[default]
    Text,
    Number,
    Integer,
    Currency,
    Percent,
    Date,
}

#[derive(Debug)]
pub(super) enum Cell {
    Blank,
    Number(f64),
    Text(String),
    Bool(bool),
    Formula(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkbookArgs {
    path: String,
    sheets: Vec<SheetArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SheetArgs {
    name: String,
    columns: Vec<ColumnModel>,
    rows: Vec<Vec<Option<CellArgs>>>,
    #[serde(default)]
    total_row: Option<Vec<Option<CellArgs>>>,
    #[serde(default = "default_freeze")]
    freeze_rows: u32,
    #[serde(default = "default_filter")]
    auto_filter: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CellArgs {
    Bool(bool),
    Number(f64),
    Text(String),
    Formula(FormulaArgs),
    Date(DateArgs),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormulaArgs {
    formula: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DateArgs {
    date: String,
}

const fn default_freeze() -> u32 {
    1
}

const fn default_filter() -> bool {
    true
}

pub(super) fn parse(value: Value) -> Result<(String, WorkbookModel), String> {
    let args: WorkbookArgs = serde_json::from_value(value)
        .map_err(|error| format!("invalid create_xlsx arguments: {error}"))?;
    if args.sheets.is_empty() {
        return Err("a workbook needs at least one sheet".to_owned());
    }
    if args.sheets.len() > MAX_SHEETS {
        return Err(format!("a workbook may have at most {MAX_SHEETS} sheets"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut budget = Budget::default();
    let mut sheets = Vec::with_capacity(args.sheets.len());
    for sheet in args.sheets {
        let name = sheet.name.trim().to_owned();
        validate_sheet_name(&name)?;
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("duplicate sheet `{name}`"));
        }
        sheets.push(normalize_sheet(name, sheet, &mut budget)?);
    }
    Ok((args.path, WorkbookModel { sheets }))
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    formulas: usize,
    expanded: usize,
}

impl Budget {
    fn account(&mut self, text: &str) -> Result<(), String> {
        if text.chars().count() > MAX_STRING_CHARS {
            return Err(format!(
                "cell text exceeds {MAX_STRING_CHARS} characters"
            ));
        }
        reject_disallowed_xml_text(text)?;
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_TEXT_BYTES {
            return Err(format!(
                "workbook text exceeds {MAX_TEXT_BYTES}-byte limit"
            ));
        }
        Ok(())
    }
}

fn normalize_sheet(
    name: String,
    sheet: SheetArgs,
    budget: &mut Budget,
) -> Result<SheetModel, String> {
    if sheet.columns.is_empty() {
        return Err(format!("sheet `{name}` needs a column"));
    }
    if sheet.columns.len() > MAX_COLUMNS {
        return Err(format!("sheet `{name}` exceeds {MAX_COLUMNS} columns"));
    }
    // Charge supplied cells (including nulls) and at least one slot per row
    // before allocating a second representation. Missing trailing cells stay implicit.
    budget.expanded += sheet.columns.len();
    for row in sheet.rows.iter().chain(&sheet.total_row) {
        budget.expanded += row.len().max(1);
    }
    if budget.expanded > MAX_EXPANDED_CELLS {
        return Err(format!(
            "workbook grid expands past {MAX_EXPANDED_CELLS} cells"
        ));
    }
    if sheet.freeze_rows as usize
        > 1 + sheet.rows.len() + usize::from(sheet.total_row.is_some())
    {
        return Err(format!(
            "sheet `{name}` freeze_rows exceeds the used rows"
        ));
    }
    let columns = sheet.columns;
    validate_columns(&name, &columns, budget)?;
    let mut normalize = |row| normalize_one_row(&name, &columns, row, budget);
    let rows = sheet
        .rows
        .into_iter()
        .map(&mut normalize)
        .collect::<Result<_, _>>()?;
    let total_row = sheet.total_row.map(normalize).transpose()?;
    Ok(SheetModel {
        name,
        columns,
        rows,
        total_row,
        freeze_rows: sheet.freeze_rows,
        auto_filter: sheet.auto_filter,
    })
}

fn validate_columns(
    sheet: &str,
    columns: &[ColumnModel],
    budget: &mut Budget,
) -> Result<(), String> {
    for column in columns {
        let header = &column.header;
        if header.trim().is_empty() {
            return Err(format!("sheet `{sheet}` has a blank header"));
        }
        budget.account(header)?;
        if let Some(width) = column.width
            && (!width.is_finite() || width <= 0.0 || width > 255.0)
        {
            return Err(format!(
                "sheet `{sheet}` column width must be between 0 and 255"
            ));
        }
    }
    Ok(())
}

fn normalize_one_row(
    sheet: &str,
    columns: &[ColumnModel],
    row: Vec<Option<CellArgs>>,
    budget: &mut Budget,
) -> Result<Vec<Cell>, String> {
    if row.len() > columns.len() {
        return Err(format!(
            "sheet `{sheet}` has a row longer than its columns"
        ));
    }
    row.into_iter()
        .zip(columns)
        .map(|(cell, column)| {
            normalize_cell(sheet, column.format, cell, budget)
        })
        .collect()
}

fn normalize_cell(
    sheet: &str,
    format: ColumnFormat,
    cell: Option<CellArgs>,
    budget: &mut Budget,
) -> Result<Cell, String> {
    let Some(cell) = cell else {
        return Ok(Cell::Blank);
    };
    match cell {
        CellArgs::Bool(value) => Ok(Cell::Bool(value)),
        CellArgs::Number(value) => number_cell(sheet, format, value),
        CellArgs::Text(text) => text_cell(sheet, format, text, budget),
        CellArgs::Formula(formula) => {
            formula_cell(sheet, formula.formula, budget)
        }
        CellArgs::Date(date) => date_cell(sheet, format, &date.date),
    }
}

fn number_cell(
    sheet: &str,
    format: ColumnFormat,
    value: f64,
) -> Result<Cell, String> {
    if !value.is_finite() || value.abs() >= MAX_NUMBER {
        return Err(format!("sheet `{sheet}` number is out of range"));
    }
    match format {
        ColumnFormat::Text => {
            Err(format!("sheet `{sheet}` text column received a number"))
        }
        ColumnFormat::Date => Err(format!(
            "sheet `{sheet}` date column requires {{\"date\":\"YYYY-MM-DD\"}}"
        )),
        ColumnFormat::Integer if value.fract() != 0.0 => Err(format!(
            "sheet `{sheet}` integer column received a fraction"
        )),
        ColumnFormat::Number
        | ColumnFormat::Integer
        | ColumnFormat::Currency
        | ColumnFormat::Percent => Ok(Cell::Number(value)),
    }
}

fn text_cell(
    sheet: &str,
    format: ColumnFormat,
    text: String,
    budget: &mut Budget,
) -> Result<Cell, String> {
    if !matches!(format, ColumnFormat::Text) {
        return Err(format!(
            "sheet `{sheet}` received text in a non-text column"
        ));
    }
    budget.account(&text)?;
    Ok(Cell::Text(text))
}

fn formula_cell(
    sheet: &str,
    formula: String,
    budget: &mut Budget,
) -> Result<Cell, String> {
    let formula = formula.trim().to_owned();
    if !formula.starts_with('=') {
        return Err(format!("sheet `{sheet}` formula must start with ="));
    }
    if formula.contains('[') {
        return Err(format!(
            "sheet `{sheet}` external workbook references are not supported"
        ));
    }
    budget.account(&formula)?;
    budget.formulas += 1;
    if budget.formulas > MAX_FORMULAS {
        return Err(format!(
            "a workbook may have at most {MAX_FORMULAS} formulas"
        ));
    }
    Ok(Cell::Formula(formula))
}

fn date_cell(
    sheet: &str,
    format: ColumnFormat,
    text: &str,
) -> Result<Cell, String> {
    if !matches!(format, ColumnFormat::Date) {
        return Err(format!(
            "sheet `{sheet}` date object is only valid in a date column"
        ));
    }
    excel_serial(text)
        .map(Cell::Number)
        .map_err(|error| format!("sheet `{sheet}` {error}"))
}

pub(super) fn excel_serial(text: &str) -> Result<f64, String> {
    if text.len() != 10
        || !text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return Err(format!("date `{text}` must be YYYY-MM-DD"));
    }
    // Excel accepts a fictitious leap day for Lotus compatibility.
    if text < "1900-01-01" || text == "1900-02-29" {
        return Err(format!("date `{text}` is not a supported calendar day"));
    }
    ExcelDateTime::parse_from_str(text)
        .map(|date| date.to_excel())
        .map_err(|error| error.to_string())
}

fn validate_sheet_name(name: &str) -> Result<(), String> {
    check_sheet_name(name).map_err(|error| error.to_string())?;
    if name.eq_ignore_ascii_case("History") {
        return Err("sheet name History is reserved".to_owned());
    }
    reject_disallowed_xml_text(name)
}

pub(super) fn used_range(sheet: &SheetModel) -> String {
    let last_row = sheet.rows.len() + usize::from(sheet.total_row.is_some());
    cell_range(0, 0, last_row as u32, (sheet.columns.len() - 1) as u16)
}
