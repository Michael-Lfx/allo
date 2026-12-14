//! Adapts a workbook grid to the shared Excel-compatible formula evaluator.

use std::collections::HashMap;

use crate::verify::ooxml_spreadsheet_checks::{
    FormulaCellInput, FormulaCellKind, FormulaSheetInput,
    evaluate_formula_cells,
};

use super::schema::{Cell, SheetModel};
use rust_xlsxwriter::utility::row_col_to_cell;

pub(super) fn formula_cache(
    sheets: &[SheetModel],
) -> Result<HashMap<(String, String), f64>, String> {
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
    let evaluated = evaluate_formula_cells(&inputs)?;
    let mut cache = HashMap::with_capacity(evaluated.len());
    for (sheet, cell, value) in evaluated {
        cache.insert((sheet, cell), value);
    }
    Ok(cache)
}

fn sheet_input(sheet: &SheetModel) -> FormulaSheetInput {
    let mut cells = Vec::new();
    for column in 0..sheet.columns.len() {
        cells.push(input(1, column, &Cell::Text(String::new())));
    }
    for (index, row) in sheet.rows.iter().enumerate() {
        push_row(&mut cells, 2 + index as u32, row);
    }
    if let Some(total) = &sheet.total_row {
        push_row(&mut cells, 2 + sheet.rows.len() as u32, total);
    }
    FormulaSheetInput {
        name: sheet.name.clone(),
        cells,
    }
}

fn push_row(cells: &mut Vec<FormulaCellInput>, row_number: u32, row: &[Cell]) {
    for (column, cell) in row.iter().enumerate() {
        if matches!(cell, Cell::Blank) {
            continue;
        }
        cells.push(input(row_number, column, cell));
    }
}

fn input(row_number: u32, column: usize, cell: &Cell) -> FormulaCellInput {
    let cell_ref = row_col_to_cell(row_number - 1, column as u16);
    let kind = match cell {
        Cell::Blank => FormulaCellKind::Blank,
        Cell::Number(value) => FormulaCellKind::Number(*value),
        Cell::Text(_) => FormulaCellKind::Text,
        Cell::Bool(value) => FormulaCellKind::Bool(*value),
        Cell::Formula(expr) => FormulaCellKind::Formula(expr.clone()),
    };
    FormulaCellInput { cell_ref, kind }
}
