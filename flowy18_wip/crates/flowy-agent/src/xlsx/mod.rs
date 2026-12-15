//! Host tool that writes an Excel workbook through the shared Office commit path.

pub mod charts;
pub mod diagnostics;
mod formula;
pub mod layout;
mod render;
pub mod schema;
mod styles;

#[cfg(test)]
mod office_tests;
#[cfg(test)]
mod sales_tests;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::ToolExecutionResult;
use flowy_agent_core::tools::{GuardedWriteHook, ToolDefinition};
use serde_json::{Value, json};

use crate::office_write::{generate, generator_tool};

pub fn definition_with_guarded_write(
    guarded_write: Option<GuardedWriteHook>,
) -> Arc<ToolDefinition> {
    generator_tool(
        "create_xlsx",
        format!(
            "Create an Excel (.xlsx) workbook in one call. Use this for .xlsx files; do not write a temporary script. Cell values are JSON null (blank), numbers, booleans, strings (text columns only), {{\"date\":\"YYYY-MM-DD\"}} (date columns only), or {{\"formula\":\"=...\"}}. Use matching typed columns for {{\"time\":\"09:30:00\"}}, {{\"datetime\":\"2026-12-15T09:30:00\"}}, {{\"duration\":\"36:20:00\"}}. Never put time text in a time column. Percent values are ratios (0.15 is 15%). Currency format has no currency symbol. Header row is Excel row 1, so the first data row is row 2. {} Pass every returned anchor to verify_artifact. A missing generator returns status=missing and writes nothing.",
            crate::verify::ooxml_spreadsheet_checks::formula_help()
        ),
        parameters(),
        guarded_write,
        execute,
    )
}

fn parameters() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["path", "sheets"],
        "properties": {
            "validate_only":{"type":"boolean","default":false},
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Output path ending in .xlsx, relative to the current turn output directory."
            },
            "styles":{"type":"object","description":"Named style objects with font,size,bold,italic,color,background (#RRGGBB),border (bool),align,vertical,wrap,num_format."},
            "sheets": {
                "type": "array",
                "minItems": 1,
                "maxItems": 32,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "columns", "rows"],
                    "properties": {
                        "name": {"type": "string", "minLength": 1, "maxLength": 31},
                        "layout":{"type":"object","description":"Optional default_style, row_styles (1-based string row -> style name), ranges [{range,style}], merges [A2:B2], row_heights, autofit, freeze_columns, conditional_formats [{range,kind:cell|color_scale|data_bar,operator,value,color}], charts [{kind:column|line|pie,at:D2,title,legend,labels,width,height,series:[{name,categories:Sheet!A2:A5,values:Sheet!B2:B5,color}]}]"},
                        "columns": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 512,
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["header"],
                                "properties": {
                                    "header": {"type": "string", "minLength": 1},
                                    "format": {
                                        "enum": ["text", "number", "integer", "currency", "percent", "date","time","datetime","duration"]
                                    },
                                    "style":{"type":"string"},
                                    "width": {"type": "number", "exclusiveMinimum": 0, "maximum": 255}
                                }
                            }
                        },
                        "rows": {"type": "array"},
                        "total_row": {
                            "type": "array",
                            "description": "Optional totals written below the data and excluded from auto_filter."
                        },
                        "freeze_rows": {"type": "integer", "minimum": 0},
                        "auto_filter": {"type": "boolean"}
                    }
                }
            }
        }
    })
}

fn execute(
    available: bool,
    arguments: Value,
    cwd: Option<&str>,
    output_root: Option<&Path>,
    guarded_write: Option<&GuardedWriteHook>,
) -> ToolExecutionResult {
    let validate_only = arguments["validate_only"] == true;
    let parsed = schema::parse(arguments);
    if available
        && let Err(message) = &parsed
        && let diagnostics::Failure::Blocked(value) =
            diagnostics::Failure::from(message.clone())
    {
        return diagnostics::Failure::Blocked(value)
            .result(validate_only, "INVALID_ARGS");
    }
    generate(
        "xlsx",
        available,
        cwd,
        output_root,
        guarded_write,
        || parsed,
        |model| {
            use std::ops::ControlFlow::{Break, Continue};
            let rendered = match render::render(model) {
                Ok(book) => book,
                Err(e) => {
                    return Break(e.result(model.validate_only, "XLSX_FAILED"));
                }
            };
            if model.validate_only {
                return Break(ToolExecutionResult::success_value(
                    json!({"status":"validated","stage":"preflight","side_effect":"none","issues":[],"truncated":false}),
                ));
            }
            let anchors: Vec<_> = rendered
                .anchors
                .iter()
                .map(|a| json!({"anchor":a.anchor,"value":a.value}))
                .collect();
            let ranges: Vec<_> = rendered
                .ranges
                .iter()
                .map(|(name, range)| json!({"sheet":name,"range":range}))
                .collect();
            Continue((
                rendered.bytes,
                json!({"sheets":rendered.sheets,"ranges":ranges,"anchors":anchors}),
            ))
        },
    )
}
