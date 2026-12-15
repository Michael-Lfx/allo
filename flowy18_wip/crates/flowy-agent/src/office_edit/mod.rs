//! Conservative Office editing tools. The first write path is XLSX copy-only.

mod package;
mod xlsx;

#[cfg(test)]
use flowy_agent_core::ToolRegistry;
use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::tools::{GuardedWriteHook, ToolDefinition, ToolSource};
use flowy_agent_core::{ToolCallArgs, ToolExecutionResult, ToolRunContext};
use flowy_core::persistence::CreateError;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::package::Package;
use self::package::{escape, patch};
use crate::xlsx::diagnostics::Failure;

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    source_path: String,
    path: String,
    revision: String,
    operations: Vec<Value>,
    #[serde(default)]
    validate_only: bool,
}

pub fn is_editor(name: &str) -> bool {
    crate::office::lookup(name)
        .is_some_and(|s| matches!(s.kind, crate::office::Kind::EditCopy(_)))
}

#[cfg(test)]
pub fn register_editors(
    registry: &ToolRegistry,
    hook: Option<GuardedWriteHook>,
) {
    crate::office::registry::editors(
        registry,
        crate::office::OfficeAccess::ReadWrite,
        hook,
    );
}

#[cfg(test)]
pub fn register_preflight(registry: &ToolRegistry) {
    crate::office::registry::editors(
        registry,
        crate::office::OfficeAccess::ValidateOnly,
        None,
    );
}

pub(crate) fn inspect_definition() -> Arc<ToolDefinition> {
    Arc::new(
        ToolDefinition::new(
            "inspect_office",
            "Inspect an existing Excel workbook without changing it. Returns sheet names, cell addresses, values and formulas. Use the returned sha256 revision when calling edit_xlsx.",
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

pub(crate) fn excel_definition(
    guarded_write: Option<GuardedWriteHook>,
    preflight: bool,
) -> Arc<ToolDefinition> {
    let mut parameters = json!({"type":"object","required":["source_path","path","revision","operations"],
        "additionalProperties":false,"properties":{
            "validate_only":{"type":"boolean","default":false},"source_path":{"type":"string"},"path":{"type":"string"},"revision":{"type":"string","pattern":"^sha256:[0-9a-f]{64}$"},
            "operations":{"type":"array","minItems":1,"maxItems":1000,"items":xlsx::schema()}}});
    // Keep the schema owned by this host tool; no shell or script fallback is exposed.
    let description = if preflight {
        parameters["required"] = json!([
            "source_path",
            "path",
            "revision",
            "operations",
            "validate_only"
        ]);
        parameters["properties"]["validate_only"] =
            json!({"type":"boolean","enum":[true]});
        "Check Excel edits in memory only. Call inspect_office for the revision. validate_only must be true. No file is created or published.".to_owned()
    } else {
        format!(
            "Edit a standard unprotected .xlsx file and save a new copy requiring verification. First call inspect_office, then provide its sha256 revision. The destination must not exist. Supports data edits, typed set_cell dates and times, set_style(range,style), set_row_height(row,height), set_column_width(column,width), merge_cells/unmerge_cells(range), set_freeze_panes(rows,columns), set_conditional_format(rule), add_chart(chart), update_chart(chart_id,chart), remove_chart(chart_id). Use create_xlsx layout conventions and inspected IDs. Pass the returned path and anchors to verify_artifact before publish_file. {}",
            crate::verify::ooxml_spreadsheet_checks::formula_help()
        )
    };
    let hook = guarded_write;
    Arc::new(
        ToolDefinition::new(
            "edit_xlsx",
            description,
            parameters,
            move |args: ToolCallArgs, context: ToolRunContext| {
                let hook = hook.clone();
                Box::pin(async move {
                    let parsed = match serde_json::from_value::<EditArgs>(args.arguments) {
                        Ok(parsed) => parsed,
                        Err(error) => return ToolExecutionResult::error("INVALID_ARGS", error.to_string()),
                    };
                    if preflight && !parsed.validate_only {
                        return ToolExecutionResult::error("VALIDATE_ONLY_REQUIRED", "Read-only Excel preflight requires validate_only=true");
                    }
                    let validate_only=parsed.validate_only;
                    let result = tokio::task::spawn_blocking(move || {
                        edit_xlsx(parsed, &context, hook.as_ref())
                    }).await;
                    match result {
                        Ok(Ok(value)) => ToolExecutionResult::success_value(value),
                        Ok(Err(error)) => error.result(validate_only,"OFFICE_EDIT_FAILED"),
                        Err(error) => ToolExecutionResult::error("OFFICE_EDIT_FAILED", error.to_string()),
                    }
                })
            },
        ).with_read_only(preflight).with_source(ToolSource::Host),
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
    let path = crate::office_write::resolve_confined_turn_path(
        context.cwd.as_deref(),
        None,
        &args.path,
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
    let pkg = Package::open(&bytes, "xlsx")?;
    let mut value = xlsx::inspect(&pkg, &args.query)?;
    value["path"] = json!(path.display().to_string());
    value["revision"] = json!(revision);
    Ok(value)
}

fn edit_xlsx(
    args: EditArgs,
    context: &ToolRunContext,
    guarded_write: Option<&GuardedWriteHook>,
) -> Result<Value, Failure> {
    if args.operations.is_empty() || args.operations.len() > 1000 {
        return Err("operations must contain 1..1000 edits".into());
    }
    let source = crate::office_write::resolve_confined_turn_path(
        context.cwd.as_deref(),
        None,
        &args.source_path,
    )?;
    let target = crate::office_write::resolve_confined_turn_path(
        context.cwd.as_deref(),
        context.output_root.as_deref(),
        &args.path,
    )?;
    ext(&source)?;
    ext(&target)?;
    if let Some(output_root) = context.output_root.as_deref()
        && !target.starts_with(output_root)
    {
        return Err(
            "destination must be inside the turn output directory".into()
        );
    }
    crate::office_write::refuse_linked_overwrite(&source)?;
    crate::office_write::refuse_linked_overwrite(&target)?;
    if flowy_core::fs::exists(&target).map_err(|e| e.to_string())? {
        return Err(Failure::blocked("DESTINATION_EXISTS", "choose_new_path"));
    }
    if flowy_core::fs::metadata(&source)
        .map_err(|e| e.to_string())?
        .len()
        > crate::office_read::MAX_OFFICE_PREVIEW_BYTES
    {
        return Err("Office package exceeds size limit".into());
    }
    let original = flowy_core::fs::read(&source).map_err(|e| e.to_string())?;
    let actual_revision = format!("sha256:{:x}", Sha256::digest(&original));
    if args.revision != actual_revision {
        return Err(Failure::blocked("REVISION_CONFLICT", "inspect_again"));
    }
    let mut pkg = Package::open(&original, "xlsx")?;
    let mut summary = xlsx::edit(&mut pkg, &args.operations)?;
    let anchors = summary
        .as_object_mut()
        .and_then(|s| s.remove("anchors"))
        .filter(|a| a.as_array().is_some_and(|rows| !rows.is_empty()))
        .ok_or_else(|| {
            Failure::blocked("NO_VERIFIABLE_CELLS", "report_limitation")
        })?;
    let mismatch = |reason: String| {
        let mut f = Failure::blocked("CANDIDATE_MISMATCH", "stop_and_report");
        if let Failure::Blocked(ref mut v) = f {
            v["issues"][0]["reason"] = json!(reason);
        }
        f
    };
    let candidate = pkg.finish().map_err(mismatch)?;
    crate::verify::validate_edit_candidate(&candidate, "xlsx")
        .map_err(mismatch)?;
    if args.validate_only {
        return Ok(
            json!({"status":"validated","stage":"preflight","side_effect":"none","issues":[],"truncated":false,"summary":summary}),
        );
    }
    let revision_after = format!("sha256:{:x}", Sha256::digest(&candidate));
    let token = guarded_write.map(|begin| begin(&target)).transpose()?;
    let published =
        flowy_core::persistence::atomic_create_durable(&target, &candidate);
    if let Err(CreateError::NotCreated(error)) = published {
        if let Some(token) = token
            && let Err(abort) = token.abort(&error.to_string())
        {
            tracing::warn!(target:"flowy.storage", error=%error, abort_error=%abort, "office edit failed and WAL abort was rejected");
        }
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(Failure::blocked(
                "DESTINATION_EXISTS",
                "choose_new_path",
            ));
        }
        return Err(Failure::Reconcile("unknown"));
    }
    // The target is visible even if unlinking the temp name or syncing its
    // parent failed. Record the bytes, never abort a published WAL intent.
    if let Some(token) = token
        && token.commit(&candidate).is_err()
    {
        return Err(Failure::Reconcile("created"));
    }
    if let Err(error) = published {
        tracing::warn!(target:"flowy.storage", ?error, "Office copy published but finalization failed");
        return Err(Failure::Reconcile("created"));
    }
    Ok(
        json!({"status":"ready","path":target.display().to_string(),"source_path":source.display().to_string(),
        "revision":actual_revision,"revision_before":actual_revision,"revision_after":revision_after,"side_effect":"created","anchors":anchors,"summary":summary,"verification_required":true}),
    )
}

pub fn validate_candidate(bytes: &[u8], ext: &str) -> Result<(), String> {
    Package::open(bytes, ext).map(|_| ())
}

/// The writer infers scalar types from result strings, so "001" and "TRUE"
/// must be stamped explicitly when the formula actually returns text.
pub fn finalize_xlsx(
    bytes: Vec<u8>,
    results: &std::collections::HashMap<
        (String, String),
        crate::verify::ooxml_spreadsheet_checks::Scalar,
    >,
    charts: bool,
) -> Result<Vec<u8>, String> {
    use crate::verify::ooxml_spreadsheet_checks::Scalar;
    if !charts && !results.values().any(|v| matches!(v, Scalar::Text(_))) {
        return Ok(bytes);
    }
    let mut pkg = Package::open(&bytes, "xlsx")?;
    let book = pkg.part_text(pkg.main())?;
    for sheet in roxmltree::Document::parse(&book)
        .map_err(|e| e.to_string())?
        .descendants()
        .filter(|n| n.has_tag_name("sheet"))
    {
        let name = sheet.attribute("name").ok_or("invalid worksheet")?;
        let id = sheet
            .attributes()
            .find(|a| a.name() == "id")
            .ok_or("missing relation")?;
        let part = pkg.related(pkg.main(), id.value())?;
        let xml = pkg.part_text(&part)?;
        let d = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
        let mut changes = Vec::new();
        for cell in d.descendants().filter(|n| n.has_tag_name("c")) {
            let Some(address) = cell.attribute("r") else {
                continue;
            };
            let Some(Scalar::Text(value)) =
                results.get(&(name.to_owned(), address.to_owned()))
            else {
                continue;
            };
            let cached = cell
                .children()
                .find(|n| n.has_tag_name("v"))
                .ok_or("missing cached text")?;
            if cell.attribute("t") == Some("str")
                && cached.text().unwrap_or("") == value
            {
                continue;
            }
            let mut fragment = xml[cell.range()].to_owned();
            let offset = cell.range().start;
            fragment.replace_range(
                cached.range().start - offset..cached.range().end - offset,
                &format!("<v>{}</v>", escape(value)?),
            );
            if let Some(t) = cell.attribute_node("t") {
                fragment.replace_range(
                    t.range().start - offset..t.range().end - offset,
                    "t=\"str\"",
                );
            } else {
                fragment.insert_str(2, " t=\"str\"");
            }
            changes.push((cell.range(), fragment));
        }
        if !changes.is_empty() {
            pkg.replace(&part, patch(&xml, changes)?)?;
        }
    }
    if charts {
        xlsx::chart_preflight(&mut pkg, true)?;
    }
    pkg.finish()
}
pub fn verify_charts(bytes: &[u8]) -> Result<(), String> {
    let mut pkg = Package::open(bytes, "xlsx")?;
    xlsx::chart_preflight(&mut pkg, false)
}
