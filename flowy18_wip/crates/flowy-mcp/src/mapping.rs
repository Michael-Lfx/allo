//! Pure conversions between MCP wire types and Flowy tool types.

use rmcp::model::{
    CallToolResult, ContentBlock as McpContent, ResourceContents,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use flowy_agent_core::{ContentBlock, ToolExecutionResult};

pub const TOOL_NAME_PREFIX: &str = "mcp__";
/// OpenAI-compatible function names are limited to 64 characters.
pub const MAX_TOOL_NAME_LEN: usize = 64;

pub const CODE_TOOL_ERROR: &str = "MCP_TOOL_ERROR";
pub const CODE_UNAVAILABLE: &str = "MCP_UNAVAILABLE";
pub const CODE_TIMEOUT: &str = "MCP_TIMEOUT";
pub const CODE_PROTOCOL: &str = "MCP_PROTOCOL_ERROR";
pub const CODE_INVALID_ARGS: &str = "MCP_INVALID_ARGUMENTS";

/// Model-facing name `mcp__<server>__<tool>`, restricted to `[A-Za-z0-9_-]`
/// and [`MAX_TOOL_NAME_LEN`]. `None` when nothing usable remains.
#[must_use]
pub fn model_tool_name(server: &str, tool: &str) -> Option<String> {
    let cleaned: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('_').is_empty() {
        return None;
    }
    let mut name = format!("{TOOL_NAME_PREFIX}{server}__{cleaned}");
    if name.len() > MAX_TOOL_NAME_LEN {
        // All characters are ASCII here, so byte truncation is char-safe.
        name.truncate(MAX_TOOL_NAME_LEN);
    }
    Some(name)
}

/// MCP `inputSchema` as a JSON Schema object the model providers accept.
#[must_use]
pub fn normalize_input_schema(schema: &Map<String, Value>) -> Value {
    let mut schema = schema.clone();
    match schema.get("type") {
        Some(Value::String(kind)) if kind == "object" => {}
        _ => {
            schema.insert("type".into(), Value::String("object".into()));
        }
    }
    if !matches!(schema.get("properties"), Some(Value::Object(_))) {
        schema.insert("properties".into(), Value::Object(Map::new()));
    }
    Value::Object(schema)
}

/// Stable SHA-256 hex digest of a tool list. Used as the provider version so
/// a changed schema invalidates parked approvals.
#[must_use]
pub fn tool_list_hash(tools: &[rmcp::model::Tool]) -> String {
    let mut sorted: Vec<&rmcp::model::Tool> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut hasher = Sha256::new();
    for tool in sorted {
        let entry = json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": &*tool.input_schema,
        });
        hasher.update(entry.to_string().as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// Convert model arguments into an MCP `arguments` object.
pub fn call_arguments(
    args: &Value,
) -> Result<Option<Map<String, Value>>, String> {
    match args {
        Value::Null => Ok(None),
        Value::Object(map) => Ok(Some(map.clone())),
        other => Err(format!(
            "tool arguments must be a JSON object, got {}",
            json_kind(other)
        )),
    }
}

const fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Map an MCP `tools/call` result onto Flowy's model-facing result.
///
/// Images, audio and binary blobs are dropped with a one-line note:
/// `ContentBlock` has no image variant, and base64 in text would be cut by
/// the tool-result truncation limit anyway.
#[must_use]
pub fn map_call_result(result: CallToolResult) -> ToolExecutionResult {
    let mut texts = Vec::new();
    let mut dropped = Vec::new();
    for block in &result.content {
        match block {
            McpContent::Text(text) => texts.push(text.text.clone()),
            McpContent::Image(image) => {
                dropped.push(format!("image ({})", image.mime_type));
            }
            McpContent::Audio(audio) => {
                dropped.push(format!("audio ({})", audio.mime_type));
            }
            McpContent::Resource(embedded) => match &embedded.resource {
                ResourceContents::TextResourceContents {
                    uri, text, ..
                } => {
                    texts.push(format!("[resource {uri}]\n{text}"));
                }
                ResourceContents::BlobResourceContents { uri, .. } => {
                    dropped.push(format!("binary resource {uri}"));
                }
                #[allow(unreachable_patterns)]
                _ => dropped.push("resource".into()),
            },
            McpContent::ResourceLink(link) => {
                texts.push(format!(
                    "[resource link] {} ({})",
                    link.name, link.uri
                ));
            }
            #[allow(unreachable_patterns)]
            _ => dropped.push("unsupported content".into()),
        }
    }
    if !dropped.is_empty() {
        texts.push(format!(
            "[omitted non-text content: {}]",
            dropped.join(", ")
        ));
    }

    if result.is_error == Some(true) {
        let message = if texts.is_empty() {
            "MCP tool reported an error".to_owned()
        } else {
            texts.join("\n")
        };
        return ToolExecutionResult::error(CODE_TOOL_ERROR, message);
    }

    let value = result.structured_content.unwrap_or(Value::Null);
    if texts.is_empty() {
        return match value {
            Value::Null => {
                ToolExecutionResult::success_text("(no content)", Value::Null)
            }
            value => ToolExecutionResult::success_value(value),
        };
    }
    ToolExecutionResult::Success {
        content: texts.into_iter().map(ContentBlock::text).collect(),
        value,
        meta: None,
        delivery: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_namespaced_cleaned_and_bounded() {
        assert_eq!(
            model_tool_name("fs", "read_file").as_deref(),
            Some("mcp__fs__read_file")
        );
        assert_eq!(
            model_tool_name("fs", "read.file/v2").as_deref(),
            Some("mcp__fs__read_file_v2")
        );
        assert_eq!(model_tool_name("fs", "..."), None);
        let long = model_tool_name("fs", &"x".repeat(100)).unwrap();
        assert_eq!(long.len(), MAX_TOOL_NAME_LEN);
        assert!(long.starts_with("mcp__fs__"));
    }

    #[test]
    fn schema_is_forced_to_object_with_properties() {
        let empty = normalize_input_schema(&Map::new());
        assert_eq!(empty, json!({"type": "object", "properties": {}}));
        let mut given = Map::new();
        given.insert("type".into(), json!("object"));
        given.insert("properties".into(), json!({"path": {"type": "string"}}));
        given.insert("required".into(), json!(["path"]));
        assert_eq!(normalize_input_schema(&given), Value::Object(given));
    }

    #[test]
    fn arguments_must_be_objects() {
        assert_eq!(call_arguments(&Value::Null), Ok(None));
        assert!(call_arguments(&json!({"a": 1})).unwrap().is_some());
        assert!(call_arguments(&json!([1])).is_err());
    }

    #[test]
    fn results_map_text_structured_errors_and_drop_images() {
        let ok = map_call_result(CallToolResult::success(vec![
            McpContent::text("hello"),
            McpContent::image("AAAA", "image/png"),
        ]));
        let ToolExecutionResult::Success { content, .. } = ok else {
            panic!("expected success");
        };
        let texts: Vec<_> =
            content.iter().filter_map(|c| c.as_text()).collect();
        assert_eq!(texts[0], "hello");
        assert!(texts[1].contains("image (image/png)"));
        assert!(!texts.iter().any(|t| t.contains("AAAA")));

        let mut structured = CallToolResult::success(Vec::new());
        structured.structured_content = Some(json!({"n": 3}));
        let ToolExecutionResult::Success { value, .. } =
            map_call_result(structured)
        else {
            panic!("expected success");
        };
        assert_eq!(value, json!({"n": 3}));

        let err =
            map_call_result(CallToolResult::error(vec![McpContent::text(
                "boom",
            )]));
        let ToolExecutionResult::Error { code, message, .. } = err else {
            panic!("expected error");
        };
        assert_eq!(code, CODE_TOOL_ERROR);
        assert_eq!(message, "boom");
    }

    #[test]
    fn hash_ignores_order_and_tracks_schema() {
        let a = rmcp::model::Tool::new("a", "A", Map::new());
        let b = rmcp::model::Tool::new("b", "B", Map::new());
        assert_eq!(
            tool_list_hash(&[a.clone(), b.clone()]),
            tool_list_hash(&[b.clone(), a.clone()])
        );
        let mut schema = Map::new();
        schema.insert("type".into(), json!("object"));
        let a2 = rmcp::model::Tool::new("a", "A", schema);
        assert_ne!(tool_list_hash(&[a, b.clone()]), tool_list_hash(&[a2, b]));
    }
}
