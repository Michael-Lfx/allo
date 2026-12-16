//! Create an opus folder and index it. The host opens the project session afterwards.

use std::path::{Path, PathBuf};

use flowy_agent_core::{SessionOrigin, ToolExecutionResult};
use flowy_creation::{
    CatalogGuard, IdPrefix, is_forbidden_opus_sidecar,
    normalization_observation, normalize_on_save,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::policy::{is_inside, lands_in_sandbox};
use crate::session::require_session;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    title: String,
    parent: String,
    #[serde(default)]
    logline: String,
}

pub fn opus_create(
    catalog_path: &Path,
    session_id: Option<&str>,
    origin: &SessionOrigin,
    cwd: Option<&Path>,
    args: &Value,
) -> ToolExecutionResult {
    let session_id = match require_session(session_id) {
        Ok(session_id) => session_id,
        Err(result) => return *result,
    };
    let args = match serde_json::from_value::<CreateArgs>(args.clone()) {
        Ok(args) => args,
        Err(error) => {
            return ToolExecutionResult::error(
                "invalid_arguments",
                error.to_string(),
            );
        }
    };
    let title = args.title.trim();
    if title.is_empty() {
        return ToolExecutionResult::error(
            "invalid_arguments",
            "title is empty",
        );
    }
    let parent = PathBuf::from(args.parent.trim());
    if !parent.is_absolute() || is_forbidden_opus_sidecar(&parent) {
        return ToolExecutionResult::error(
            "invalid_parent",
            "parent must be an absolute directory outside .flowy",
        );
    }
    if !matches!(origin, SessionOrigin::Project { .. })
        && lands_in_sandbox(cwd, &parent)
    {
        return ToolExecutionResult::error(
            "sandbox_parent",
            "choose a parent outside the conversation sandbox",
        );
    }
    if flowy_core::fs::metadata(&parent).is_err() {
        return ToolExecutionResult::error(
            "missing_parent",
            "the parent directory does not exist",
        );
    }
    let mut guard = match CatalogGuard::open(catalog_path) {
        Ok(guard) => guard,
        Err(error) => {
            return ToolExecutionResult::error("catalog", error.to_string());
        }
    };
    if guard.catalog().bound_to(session_id).is_some() {
        return ToolExecutionResult::error(
            "session_occupied",
            "this session already has an opus; open a new session",
        );
    }
    let folder_name = folder_name(title);
    let folder = parent.join(&folder_name);
    if is_forbidden_opus_sidecar(&folder) || !is_inside(&parent, &folder) {
        return ToolExecutionResult::error(
            "invalid_parent",
            "the opus folder escaped the parent directory",
        );
    }
    if flowy_core::fs::metadata(&folder).is_ok() {
        return ToolExecutionResult::error(
            "folder_exists",
            "an opus folder with this title already exists",
        );
    }
    let observation = match write_skeleton(&folder, title, args.logline.trim())
    {
        Ok(observation) => observation,
        Err(error) => return ToolExecutionResult::error("write", error),
    };
    if let Err(error) = guard.catalog_mut().adopt_folder(&folder) {
        return ToolExecutionResult::error("catalog", error.to_string());
    }
    let opus_id = guard
        .catalog()
        .works()
        .iter()
        .find(|work| work.folder() == folder_text(&folder))
        .map_or_default(|work| work.opus_id().to_string());
    if opus_id.is_empty() {
        return ToolExecutionResult::error(
            "catalog",
            "the new opus was not indexed",
        );
    }
    if let Err(error) = guard.commit() {
        return ToolExecutionResult::error("catalog", error.to_string());
    }
    let text = format!(
        "{observation}\nopus {opus_id}\nfolder {}\n宿主应打开这个作品的项目会话，不要在当前 Home 会话里改写正文。",
        folder.display()
    );
    ToolExecutionResult::success_text(
        text,
        json!({
            "opus_id": opus_id,
            "folder": folder_text(&folder),
            "switch_session": true
        }),
    )
}

fn write_skeleton(
    folder: &Path,
    title: &str,
    logline: &str,
) -> Result<String, String> {
    flowy_core::fs::create_dir_all(folder.join("设定集").join("角色"))
        .map_err(|error| error.to_string())?;
    flowy_core::fs::create_dir_all(folder.join("笔记"))
        .map_err(|error| error.to_string())?;
    let opus = format!(
        "---\nschema_version: 1\ntitle: {}\n---\n\n{logline}\n",
        yaml_scalar(title)
    );
    let outcome = normalize_on_save(&opus, IdPrefix::Opus)
        .map_err(|error| error.to_string())?;
    write_durable(&folder.join("opus.md"), &outcome.text)?;
    write_durable(
        &folder.join("设定集").join("风格.md"),
        "---\nschema_version: 1\n---\n\n画幅: 16:9\n",
    )?;
    write_durable(&folder.join("笔记").join("连续性.md"), "# 连续性\n")?;
    write_durable(&folder.join("笔记").join("进度.md"), "# 进度\n")?;
    Ok(normalization_observation(&outcome))
}

fn write_durable(path: &Path, text: &str) -> Result<(), String> {
    flowy_core::persistence::atomic_write_durable(path, text.as_bytes())
        .map_err(|error| error.to_string())
}

fn folder_name(title: &str) -> String {
    let mut name = String::new();
    for ch in title.chars().take(80) {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || ch.is_control()
        {
            name.push('·');
        } else {
            name.push(ch);
        }
    }
    let name = name.trim().trim_matches('.').to_string();
    if name.is_empty() || name == ".flowy" {
        String::from("未命名作品")
    } else {
        name
    }
}

fn yaml_scalar(value: &str) -> String {
    let plain = value
        .chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '·'));
    if plain && !value.is_empty() {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn folder_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
