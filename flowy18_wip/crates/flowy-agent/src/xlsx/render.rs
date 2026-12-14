//! Builds an `.xlsx` package in memory and stamps formula caches.

use rust_xlsxwriter::{Formula, Workbook, Worksheet, XlsxError};

use crate::verify::{
    DeckAnchor,
    ooxml_spreadsheet_checks::{format_excel_number, generated_xlsx_anchors},
};
use rust_xlsxwriter::utility::row_col_to_cell;

use super::formula::formula_cache;
use super::schema::{Cell, MAX_ANCHORS, SheetModel, WorkbookModel, used_range};
use super::styles::Formats;

pub(super) struct RenderedBook {
    pub bytes: Vec<u8>,
    pub sheets: Vec<String>,
    pub ranges: Vec<(String, String)>,
    pub anchors: Vec<DeckAnchor>,
}

pub(super) fn render(book: &WorkbookModel) -> Result<RenderedBook, String> {
    let cache = formula_cache(&book.sheets)?;
    let formats = Formats::new();
    let mut workbook = Workbook::new();
    for sheet in &book.sheets {
        let worksheet = workbook.add_worksheet();
        write_sheet(worksheet, sheet, &cache, &formats)?;
    }
    let bytes = workbook
        .save_to_buffer()
        .map_err(|error| format!("xlsx package failed: {error}"))?;
    drop(workbook);
    let anchors = generated_xlsx_anchors(&bytes, &cache, MAX_ANCHORS)?;
    Ok(RenderedBook {
        bytes,
        sheets: book.sheets.iter().map(|sheet| sheet.name.clone()).collect(),
        ranges: book
            .sheets
            .iter()
            .map(|sheet| (sheet.name.clone(), used_range(sheet)))
            .collect(),
        anchors,
    })
}

fn write_sheet(
    worksheet: &mut Worksheet,
    sheet: &SheetModel,
    cache: &std::collections::HashMap<(String, String), f64>,
    formats: &Formats,
) -> Result<(), String> {
    worksheet.set_name(&sheet.name).map_err(show_error)?;
    for (column, spec) in sheet.columns.iter().enumerate() {
        let width = spec.width.unwrap_or(18.0);
        let index = u16::try_from(column).map_err(|_| {
            format!("sheet `{}` has too many columns", sheet.name)
        })?;
        worksheet
            .set_column_width(index, width)
            .map_err(show_error)?;
        worksheet
            .write_string_with_format(0, index, &spec.header, formats.header())
            .map_err(show_error)?;
    }
    for (row_index, row) in sheet.rows.iter().enumerate() {
        write_row(worksheet, sheet, 1 + row_index as u32, row, cache, formats)?;
    }
    if let Some(total) = &sheet.total_row {
        write_row(
            worksheet,
            sheet,
            1 + sheet.rows.len() as u32,
            total,
            cache,
            formats,
        )?;
    }
    if sheet.auto_filter {
        let last_col =
            u16::try_from(sheet.columns.len().saturating_sub(1)).unwrap_or(0);
        worksheet
            .autofilter(0, 0, sheet.rows.len() as u32, last_col)
            .map_err(show_error)?;
    }
    if sheet.freeze_rows > 0 {
        worksheet
            .set_freeze_panes(sheet.freeze_rows, 0)
            .map_err(show_error)?;
    }
    Ok(())
}

fn write_row(
    worksheet: &mut Worksheet,
    sheet: &SheetModel,
    row: u32,
    cells: &[Cell],
    cache: &std::collections::HashMap<(String, String), f64>,
    formats: &Formats,
) -> Result<(), String> {
    for (column, cell) in cells.iter().enumerate() {
        let index = u16::try_from(column).map_err(|_| {
            format!("sheet `{}` has too many columns", sheet.name)
        })?;
        write_cell(worksheet, sheet, row, index, cell, cache, formats)?;
    }
    Ok(())
}

fn write_cell(
    worksheet: &mut Worksheet,
    sheet: &SheetModel,
    row: u32,
    column: u16,
    cell: &Cell,
    cache: &std::collections::HashMap<(String, String), f64>,
    formats: &Formats,
) -> Result<(), String> {
    let format = sheet.columns[usize::from(column)].format;
    let sheet_name = sheet.name.as_str();
    match cell {
        Cell::Blank => Ok(()),
        Cell::Number(value) => worksheet
            .write_number_with_format(
                row,
                column,
                *value,
                formats.for_column(format),
            )
            .map(|_| ())
            .map_err(show_error),
        Cell::Text(text) => worksheet
            .write_string_with_format(row, column, text, formats.text())
            .map(|_| ())
            .map_err(show_error),
        Cell::Bool(value) => worksheet
            .write_boolean(row, column, *value)
            .map(|_| ())
            .map_err(show_error),
        Cell::Formula(expr) => {
            let cell_ref = row_col_to_cell(row, column);
            let value = cache
                .get(&(sheet_name.to_owned(), cell_ref.clone()))
                .copied()
                .ok_or_else(|| {
                    format!(
                        "{sheet_name}!{cell_ref}: formula was not evaluated"
                    )
                })?;
            let formula =
                Formula::new(expr).set_result(format_excel_number(value));
            worksheet
                .write_formula_with_format(
                    row,
                    column,
                    formula,
                    formats.for_formula(format),
                )
                .map(|_| ())
                .map_err(show_error)
        }
    }
}

fn show_error(error: XlsxError) -> String {
    error.to_string()
}
