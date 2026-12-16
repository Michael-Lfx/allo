//! Write or remove one bible card inside the bound opus folder.

use std::path::Path;

use flowy_agent_core::{SessionOrigin, ToolExecutionResult};
use flowy_creation::{IdPrefix, normalization_observation, normalize_on_save};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::policy::{is_project, relative_inside};
use crate::session::{bound_folder, require_session};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BibleArgs {
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    delete: bool,
}

pub fn bible_upsert(
    catalog_path: &Path,
    session_id: Option<&str>,
    origin: &SessionOrigin,
    args: &Value,
) -> ToolExecutionResult {
    if !is_project(origin) {
        return ToolExecutionResult::error(
            "home_session",
            "creation writes belong to the project session",
        );
    }
    let session_id = match require_session(session_id) {
        Ok(session_id) => session_id,
        Err(result) => return *result,
    };
    let args = match serde_json::from_value::<BibleArgs>(args.clone()) {
        Ok(args) => args,
        Err(error) => {
            return ToolExecutionResult::error(
                "invalid_arguments",
                error.to_string(),
            );
        }
    };
    let folder = match bound_folder(catalog_path, session_id) {
        Ok(folder) => folder,
        Err(result) => return *result,
    };
    let Some(relative) = card_relative(&args.kind, args.name.trim()) else {
        return ToolExecutionResult::error(
            "invalid_arguments",
            "kind must be character, place, prop, or style, with a file-safe name",
        );
    };
    let Some(path) = relative_inside(&folder, &relative) else {
        return ToolExecutionResult::error(
            "invalid_path",
            "the card path escaped the opus folder",
        );
    };
    if args.delete {
        return delete_card(&path);
    }
    match write_card(&path, &args.kind, &args.body) {
        Ok(observation) => ToolExecutionResult::success_text(
            observation,
            json!({ "path": relative, "deleted": false }),
        ),
        Err(message) => ToolExecutionResult::error("write", message),
    }
}

fn card_relative(kind: &str, name: &str) -> Option<String> {
    if kind == "style" {
        return Some(String::from("设定集/风格.md"));
    }
    let file_name = file_name(name)?;
    let dir = match kind {
        "character" => "设定集/角色",
        "place" => "设定集/地点",
        "prop" => "设定集/道具",
        _ => return None,
    };
    Some(format!("{dir}/{file_name}.md"))
}

fn file_name(name: &str) -> Option<String> {
    if name.is_empty() || name.chars().count() > 80 {
        return None;
    }
    if name.chars().any(|ch| {
        matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || ch.is_control()
    }) {
        return None;
    }
    let trimmed = name.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == ".flowy" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn write_card(path: &Path, kind: &str, body: &str) -> Result<String, String> {
    if let Some(parent) = path.parent() {
        flowy_core::fs::create_dir_all(parent)
            .map_err(|error| error.to_string())?;
    }
    if kind == "style" {
        let text = if body.trim().is_empty() {
            "---\nschema_version: 1\n---\n".to_string()
        } else {
            body.to_string()
        };
        flowy_core::persistence::atomic_write_durable(path, text.as_bytes())
            .map_err(|error| error.to_string())?;
        return Ok(String::new());
    }
    let prefix = match kind {
        "character" => IdPrefix::Character,
        "place" => IdPrefix::Location,
        "prop" => IdPrefix::Prop,
        _ => {
            return Err(String::from("unsupported card"));
        }
    };
    let outcome =
        normalize_on_save(body, prefix).map_err(|error| error.to_string())?;
    flowy_core::persistence::atomic_write_durable(
        path,
        outcome.text.as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    Ok(normalization_observation(&outcome))
}

fn delete_card(path: &Path) -> ToolExecutionResult {
    match flowy_core::fs::remove_file(path) {
        Ok(()) => ToolExecutionResult::success_text(
            "已删除",
            json!({ "deleted": true }),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ToolExecutionResult::error(
                "missing_card",
                "the card file is missing",
            )
        }
        Err(error) => ToolExecutionResult::error("write", error.to_string()),
    }
}
