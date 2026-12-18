//! Read-only Office inspection.
mod package;
pub mod preflight;
mod xlsx;

use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::tools::{ToolDefinition, ToolSource};
use flowy_agent_core::{ToolCallArgs, ToolExecutionResult, ToolRunContext};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::package::Package;
#[derive(Clone, Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Query {
    #[serde(default)]
    sheet: Option<String>,
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    slide: Option<usize>,
    #[serde(default)]
    cursor: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectArgs {
    path: String,
    #[serde(flatten)]
    query: Query,
}

pub fn inspect_definition() -> Arc<ToolDefinition> {
    Arc::new(
        ToolDefinition::new(
            "inspect_office",
            "Inspect an existing Excel workbook without changing it. Returns sheet names, cell addresses, values and formulas. Use the returned sha256 revision for Excel Skill preflight.",
            json!({"type":"object","required":["path"],"additionalProperties":false,
                "properties":{"path":{"type":"string"},"sheet":{"type":"string"},"range":{"type":"string"},"slide":{"type":"integer","minimum":1},"cursor":{"type":"integer","minimum":0}}}),
            move |args: ToolCallArgs, context: ToolRunContext| {
                Box::pin(async move {
                    let parsed = match serde_json::from_value::<InspectArgs>(args.arguments) {
                        Ok(parsed) => parsed,
                        Err(error) => return ToolExecutionResult::error("INVALID_ARGS", error.to_string()),
                    };
                    match tokio::task::spawn_blocking(move ||inspect_file(&parsed,&context)).await {
                        Ok(Ok(value)) => ToolExecutionResult::success_value(value),
                        Ok(Err(error)) => ToolExecutionResult::error("OFFICE_INSPECT_FAILED", error),
                        Err(error) => ToolExecutionResult::error("OFFICE_INSPECT_FAILED", error.to_string()),
                    }
                })
            },
        ).with_read_only(true).with_source(ToolSource::Host),
    )
}

fn ext(path: &Path) -> Result<&str, String> {
    path.extension()
        .and_then(|v| v.to_str())
        .filter(|v| v.eq_ignore_ascii_case("xlsx"))
        .map(|_| "xlsx")
        .ok_or_else(|| "path must end with .xlsx".to_owned())
}

fn inspect_file(
    args: &InspectArgs,
    context: &ToolRunContext,
) -> Result<Value, String> {
    let (path, bytes, revision) = snapshot(&args.path, context)?;
    let pkg = Package::open(&bytes, "xlsx")?;
    let mut value = xlsx::inspect(&pkg, &args.query)?;
    value["path"] = json!(path.display().to_string());
    value["revision"] = json!(revision);
    Ok(value)
}
fn snapshot(
    raw: &str,
    context: &ToolRunContext,
) -> Result<(std::path::PathBuf, Vec<u8>, String), String> {
    let path = crate::office_write::resolve_confined_turn_path(
        context.cwd.as_deref(),
        None,
        raw,
    )?;
    ext(&path)?;
    crate::office_write::refuse_linked_overwrite(&path)?;
    if flowy_core::fs::metadata(&path)
        .map_err(|e| e.to_string())?
        .len()
        > crate::office_read::MAX_OFFICE_PREVIEW_BYTES
    {
        return Err("Office package exceeds size limit".into());
    }
    let bytes = flowy_core::fs::read(&path).map_err(|e| e.to_string())?;
    let revision = format!("sha256:{:x}", Sha256::digest(&bytes));
    Ok((path, bytes, revision))
}

pub fn verify_charts(bytes: &[u8]) -> Result<(), String> {
    xlsx::verify_charts(&Package::open(bytes, "xlsx")?)
}
