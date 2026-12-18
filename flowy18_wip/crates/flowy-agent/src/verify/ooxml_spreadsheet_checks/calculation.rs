//! Scalar results survive generation, editing and independent OOXML readback.
/// In-memory workbook used for formula verification.
pub struct FormulaSheetInput {
    pub name: String,
    pub cells: Vec<FormulaCellInput>,
}

pub struct FormulaCellInput {
    pub cell_ref: String,
    pub kind: FormulaCellKind,
}

#[derive(Debug, Clone)]
pub enum FormulaCellKind {
    Blank,
    Number(f64),
    Text(String),
    Bool(bool),
    Formula(String),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
}
impl Scalar {
    pub fn raw(&self) -> String {
        match self {
            Self::Number(n) => format_excel_number(*n),
            Self::Text(t) => t.clone(),
            Self::Bool(b) => u8::from(*b).to_string(),
        }
    }
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Number(_) => "n",
            Self::Text(_) => "str",
            Self::Bool(_) => "b",
        }
    }
}
pub type Values = Vec<(String, String, Scalar)>;

pub fn format_excel_number(value: f64) -> String {
    if !value.is_finite() || value == 0.0 {
        return "0".to_owned();
    }
    format!("{value}")
}

pub fn parse_cell_coords(raw: &str) -> Option<(usize, u32)> {
    let (row, col, _, _) = formualizer_common::parse_a1_1based(raw).ok()?;
    Some(((col - 1) as usize, row))
}
