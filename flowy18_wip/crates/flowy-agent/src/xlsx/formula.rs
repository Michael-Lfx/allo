//! Adapts a workbook grid to the shared Excel-compatible formula evaluator.

use std::collections::HashMap;

use crate::verify::ooxml_spreadsheet_checks::{
    FormulaCellInput, FormulaSheetInput, evaluate_checked,
};

use super::schema::{Cell, SheetModel};
use rust_xlsxwriter::utility::row_col_to_cell;

pub(super) fn formula_cache(
    sheets: &[SheetModel],
) -> Result<
    HashMap<(String, String), crate::verify::ooxml_spreadsheet_checks::Scalar>,
    super::diagnostics::Failure,
> {
    if !sheets.iter().any(|sheet| {
        sheet
            .rows
            .iter()
            .chain(&sheet.total_row)
            .flatten()
            .any(|cell| matches!(cell, Cell::Formula(_)))
    }) {
        return Ok(HashMap::new());
    }
    let inputs: Vec<FormulaSheetInput> =
        sheets.iter().map(sheet_input).collect();
    let evaluated = evaluate_checked(&inputs)
        .map_err(super::diagnostics::Failure::Blocked)?;
    Ok(evaluated
        .into_iter()
        .map(|(sheet, cell, v)| ((sheet, cell), v))
        .collect())
}

fn sheet_input(sheet: &SheetModel) -> FormulaSheetInput {
    let mut cells = Vec::new();
    for (column, spec) in sheet.columns.iter().enumerate() {
        cells.push(input(1, column, &Cell::Text(spec.header.clone())));
    }
    for (index, row) in sheet.rows.iter().chain(&sheet.total_row).enumerate() {
        for (column, cell) in row.iter().enumerate() {
            if !matches!(cell, Cell::Blank) {
                cells.push(input(index as u32 + 2, column, cell));
            }
        }
    }
    FormulaSheetInput {
        name: sheet.name.clone(),
        cells,
    }
}

fn input(row_number: u32, column: usize, cell: &Cell) -> FormulaCellInput {
    let cell_ref = row_col_to_cell(row_number - 1, column as u16);
    let kind = match cell {
        // Empty formatted strings are stored as blank cells by rust_xlsxwriter.
        Cell::Text(s) if s.is_empty() => Cell::Blank,
        _ => cell.clone(),
    };
    FormulaCellInput { cell_ref, kind }
}
