//! Builds an `.xlsx` package in memory and stamps formula caches.

use rust_xlsxwriter::{Formula, Workbook, Worksheet, XlsxError};

use crate::verify::{
    DeckAnchor,
    ooxml_spreadsheet_checks::{Scalar, generated_xlsx_anchors},
};
use rust_xlsxwriter::utility::row_col_to_cell;

use super::formula::formula_cache;
use super::schema::ColumnFormat;
use super::schema::{Cell, MAX_ANCHORS, SheetModel, WorkbookModel, used_range};

pub(super) struct RenderedBook {
    pub bytes: Vec<u8>,
    pub sheets: Vec<String>,
    pub ranges: Vec<(String, String)>,
    pub anchors: Vec<DeckAnchor>,
}

pub(super) fn render(
    book: &WorkbookModel,
) -> Result<RenderedBook, super::diagnostics::Failure> {
    let cache = formula_cache(&book.sheets)?;
    let mut workbook = Workbook::new();
    for sheet in &book.sheets {
        let worksheet = workbook.add_worksheet();
        let palette = super::layout::Palette::new(sheet, &book.styles)?;
        write_sheet(worksheet, sheet, &cache, &palette)?;
    }
    let bytes = workbook
        .save_to_buffer()
        .map_err(|error| format!("xlsx package failed: {error}"))?;
    drop(workbook);
    let bytes = crate::office_edit::finalize_xlsx(
        bytes,
        &cache,
        book.sheets.iter().any(|s| !s.layout.charts.is_empty()),
    )?;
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
    cache: &std::collections::HashMap<(String, String), Scalar>,
    palette: &super::layout::Palette<'_>,
) -> Result<(), String> {
    let header = super::styles::header();
    worksheet.set_name(&sheet.name).map_err(show_error)?;
    super::layout::merge(worksheet, sheet)?;
    for (column, spec) in sheet.columns.iter().enumerate() {
        let width = spec.width.unwrap_or(18.0);
        let index = u16::try_from(column).map_err(|_| {
            format!("sheet `{}` has too many columns", sheet.name)
        })?;
        worksheet
            .set_column_width(index, width)
            .map_err(show_error)?;
        worksheet
            .write_string_with_format(
                0,
                index,
                &spec.header,
                &palette.format(sheet, 0, index, header.clone())?,
            )
            .map_err(show_error)?;
    }
    for (i, cells) in sheet.rows.iter().chain(&sheet.total_row).enumerate() {
        for (j, cell) in cells.iter().enumerate() {
            write_cell(
                worksheet,
                sheet,
                (i as u32 + 1, j as u16),
                cell,
                cache,
                palette,
            )?;
        }
    }
    if sheet.auto_filter {
        let last_col =
            u16::try_from(sheet.columns.len().saturating_sub(1)).unwrap_or(0);
        worksheet
            .autofilter(0, 0, sheet.rows.len() as u32, last_col)
            .map_err(show_error)?;
    }
    super::layout::decorate(worksheet, sheet)
}

fn write_cell(
    worksheet: &mut Worksheet,
    sheet: &SheetModel,
    pos: (u32, u16),
    cell: &Cell,
    cache: &std::collections::HashMap<(String, String), Scalar>,
    palette: &super::layout::Palette<'_>,
) -> Result<(), String> {
    let (row, column) = pos;
    let format = sheet.columns[usize::from(column)].format;
    let sheet_name = sheet.name.as_str();
    let kind = match cell {
        Cell::Formula(_) if format == ColumnFormat::Text => {
            ColumnFormat::Number
        }
        Cell::Text(_) => ColumnFormat::Text,
        _ => format,
    };
    let styled = palette.format(sheet, row, column, kind.base())?;
    match cell {
        Cell::Blank => worksheet.write_blank(row, column, &styled),
        Cell::Number(n) => {
            worksheet.write_number_with_format(row, column, *n, &styled)
        }
        Cell::Text(s) => {
            worksheet.write_string_with_format(row, column, s, &styled)
        }
        Cell::Bool(b) => {
            worksheet.write_boolean_with_format(row, column, *b, &styled)
        }
        Cell::Formula(expr) => {
            let cell_ref = row_col_to_cell(row, column);
            let value = cache
                .get(&(sheet_name.to_owned(), cell_ref.clone()))
                .ok_or_else(|| {
                format!("{sheet_name}!{cell_ref}: formula was not evaluated")
            })?;
            let formula = Formula::new(expr).set_result(value.writer_result());
            worksheet.write_formula_with_format(row, column, formula, &styled)
        }
    }
    .map(|_| ())
    .map_err(show_error)
}

fn show_error(error: XlsxError) -> String {
    error.to_string()
}
