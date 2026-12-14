//! Host tool that writes an Excel workbook through the shared Office commit path.

mod formula;
mod render;
mod schema;
mod styles;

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
        "Create an Excel (.xlsx) workbook in one call. Use this for .xlsx files; do not write a temporary script. Cell values are JSON null (blank), numbers, booleans, strings (text columns only), {\"date\":\"YYYY-MM-DD\"} (date columns only), or {\"formula\":\"=...\"}. Percent values are ratios (0.15 is 15%). Currency format has no currency symbol. Header row is Excel row 1, so the first data row is row 2. Formulas may use + - * /, cross-sheet references, and SUM, AVERAGE, MIN, MAX, ABS, ROUND (digits -8 to 4), and SUBTOTAL codes 1, 4, 5, and 9. Pass every returned anchor to verify_artifact. A missing generator returns status=missing and writes nothing.",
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
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Output path ending in .xlsx, relative to the current turn output directory."
            },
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
                                        "enum": ["text", "number", "integer", "currency", "percent", "date"]
                                    },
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
    generate(
        "xlsx",
        available,
        cwd,
        output_root,
        guarded_write,
        || schema::parse(arguments),
        |model| {
            let rendered = render::render(model)?;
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
            Ok((
                rendered.bytes,
                json!({"sheets":rendered.sheets,"ranges":ranges,"anchors":anchors}),
            ))
        },
    )
}
