//! Host tool that writes a Word document through the shared Office commit path.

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
        "create_docx",
        "Create a Word (.docx) document in one call. Use this for .docx files; do not write a temporary script. Layout is fixed: A4, 2.54 cm margins, Calibri / Microsoft YaHei. Blocks are heading (level 1-3), paragraph (text with optional bold, or runs of {text, bold}), list ({ordered, items}), table ({headers, rows}), and page_break. Omit bookmarks by default. Immediately pass the returned path and anchors to verify_artifact without shell or XML post-processing. A missing generator returns status=missing and writes nothing.",
        parameters(),
        guarded_write,
        execute,
    )
}

fn parameters() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["path", "title", "blocks"],
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Output path ending in .docx, relative to the current turn output directory."
            },
            "title": {"type": "string", "minLength": 1},
            "blocks": {
                "type": "array",
                "maxItems": 400,
                "description": "heading, paragraph, list, table, or page_break. For paragraph, use text with optional bold OR runs with per-run bold. Omit bookmark for automatic naming. Page breaks and empty text cannot carry a bookmark.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["type"],
                    "properties": {
                        "type": {"enum": ["heading", "paragraph", "list", "table", "page_break"]},
                        "level": {"type": "integer", "minimum": 1, "maximum": 3},
                        "text": {"type": "string"},
                        "bold": {"type": "boolean", "description": "Only for paragraph with text. For runs set bold on each run instead."},
                        "runs": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["text"],
                                "properties": {
                                    "text": {"type": "string"},
                                    "bold": {"type": "boolean"}
                                }
                            }
                        },
                        "ordered": {"type": "boolean"},
                        "items": {"type": "array"},
                        "headers": {"type": "array", "items": {"type": "string"}},
                        "rows": {
                            "type": "array",
                            "items": {"type": "array", "items": {"type": "string"}}
                        },
                        "bookmark": {
                            "type": "string", "minLength": 1, "maxLength": 40,
                            "pattern": "^[A-Za-z][A-Za-z0-9_]{0,39}$",
                            "description": "Omit by default. Explicit names must be unique ignoring case, start with an ASCII letter, and use only ASCII letters, digits and underscores. No hyphens. doc_title is reserved."
                        }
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
        "docx",
        available,
        cwd,
        output_root,
        guarded_write,
        || schema::parse(arguments),
        |model| {
            use std::ops::ControlFlow::{Break, Continue};
            let rendered = match render::render(model) {
                Ok(doc) => doc,
                Err(e) => {
                    return Break(ToolExecutionResult::error("DOCX_FAILED", e));
                }
            };
            let anchors: Vec<_> = rendered
                .anchors
                .iter()
                .map(|a| json!({"name":a.name,"text":a.text}))
                .collect();
            Continue((
                rendered.bytes,
                json!({"blocks":rendered.blocks,"anchors":anchors}),
            ))
        },
    )
}
