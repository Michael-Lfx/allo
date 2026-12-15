//! Product allowlist shared by Formualizer admission, dependency inspection and tool help.
use serde_json::{Value, json};
pub(super) const MAX_RANGE_CELLS: usize = 50_000;
pub(super) const NAMES: &[&str] = &[
    "SUM",
    "AVERAGE",
    "MIN",
    "MAX",
    "ABS",
    "ROUND",
    "SUBTOTAL",
    "SUMIF",
    "COUNTIF",
    "COUNTA",
    "LARGE",
    "SUMIFS",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "IF",
    "IFERROR",
    "AND",
    "OR",
    "NOT",
    "COUNT",
    "COUNTBLANK",
    "SMALL",
    "MEDIAN",
    "DATE",
    "TIME",
    "YEAR",
    "MONTH",
    "DAY",
    "HOUR",
    "MINUTE",
    "SECOND",
    "VLOOKUP",
    "XLOOKUP",
    "INDEX",
    "MATCH",
    "ROUNDUP",
    "ROUNDDOWN",
    "INT",
    "MOD",
];
const LIMITS: &str = "Scalar results only. ROUND digits: integer literal -8..4. SUBTOTAL codes 1/4/5/9. Text/numeric criteria, comparisons and wildcards. Use exact VLOOKUP(...,FALSE), MATCH(...,0) and XLOOKUP(...). No dynamic/external references.";
pub fn formula_help() -> String {
    format!(
        "Use + - * /, cross-sheet references and only {}. {LIMITS} Max {MAX_RANGE_CELLS} cells/range. validate_only=true checks without writing. Never probe by writing files.",
        NAMES.join(", ")
    )
}
pub fn formula_support() -> Value {
    json!({"version":1,"functions":NAMES,"limits":{"arguments":LIMITS,"range_cells":MAX_RANGE_CELLS,"formulas":super::MAX_FORMULAS,"references":super::static_refs::EDGE_BUDGET}})
}
