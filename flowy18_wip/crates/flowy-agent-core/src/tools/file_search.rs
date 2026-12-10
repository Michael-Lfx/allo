//! Built-in `glob` and `grep` file search tools with bounded non-following traversal.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::tools::builtin::{is_windows_reparse_point, resolve_tool_path};
use crate::tools::file_read::{
    MAX_READ_FILE_BYTES, sensitive_credential_path_reason,
};
use crate::tools::matcher::glob_match;
use crate::tools::registry::ToolDefinition;
use crate::types::{ToolCallArgs, ToolExecutionResult, ToolRunContext};

const MAX_GLOB_PATTERN_CHARS: usize = 4_096;
const MAX_WALK_DEPTH: usize = 16;
const MAX_WALK_ENTRIES: usize = 5_000;
const MAX_GREP_MATCHES: usize = 500;

#[derive(Deserialize)]
struct GlobArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize)]
struct GlobResult {
    matches: Vec<String>,
    count: usize,
}

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    include: Option<String>,
}

#[derive(Serialize)]
struct GrepMatch {
    path: String,
    line: u64,
    text: String,
}

pub(super) fn glob_tool() -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "description": "Glob pattern; ** crosses directories." },
            "path": { "type": "string", "description": "Base directory (default: cwd)." }
        },
        "required": ["pattern"]
    });
    Arc::new(
        ToolDefinition::new(
            "glob",
            "List files matching a glob pattern under a directory.",
            parameters,
            |args: ToolCallArgs, run_ctx: ToolRunContext| {
                Box::pin(async move { execute_glob(args, run_ctx).await })
            },
        )
        .with_read_only(true),
    )
}

pub(super) fn grep_tool() -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "description": "Regular expression to search for." },
            "path": { "type": "string", "description": "File or directory to search (default: cwd)." },
            "include": { "type": "string", "description": "Optional glob filter over file names." }
        },
        "required": ["pattern"]
    });
    Arc::new(
        ToolDefinition::new(
            "grep",
            "Search files for lines matching a regular expression, returning matches with line numbers.",
            parameters,
            |args: ToolCallArgs, run_ctx: ToolRunContext| {
                Box::pin(async move { execute_grep(args, run_ctx).await })
            },
        )
        .with_read_only(true),
    )
}

async fn execute_glob(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
) -> ToolExecutionResult {
    let parsed: GlobArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ToolExecutionResult::error("INVALID_ARGS", err.to_string());
        }
    };
    if parsed.pattern.chars().count() > MAX_GLOB_PATTERN_CHARS {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            format!(
                "glob pattern exceeds {MAX_GLOB_PATTERN_CHARS} character limit"
            ),
        );
    }
    let base = resolve_search_base(parsed.path.as_deref(), &run_ctx);
    let matches = walk_entries(&base, false)
        .await
        .into_iter()
        .filter(|path| {
            path.strip_prefix(&base).is_ok_and(|rel| {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                glob_match(&parsed.pattern, &rel_str)
            })
        })
        .collect::<Vec<_>>();

    let relative: Vec<String> = matches
        .iter()
        .map(|m| {
            let rel = m.strip_prefix(&base).unwrap_or(m);
            let rel = rel.to_string_lossy().replace('\\', "/");
            rel.trim_start_matches('/').to_owned()
        })
        .collect();
    let value = serde_json::to_value(&GlobResult {
        count: relative.len(),
        matches: relative.clone(),
    })
    .unwrap_or(Value::Null);
    let text = if relative.is_empty() {
        format!("no files match {}", parsed.pattern)
    } else {
        relative.join("\n")
    };
    ToolExecutionResult::success_text(text, value)
}

async fn execute_grep(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
) -> ToolExecutionResult {
    let parsed: GrepArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ToolExecutionResult::error("INVALID_ARGS", err.to_string());
        }
    };
    if let Some(include) = &parsed.include
        && include.chars().count() > MAX_GLOB_PATTERN_CHARS
    {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            format!(
                "include glob exceeds {MAX_GLOB_PATTERN_CHARS} character limit"
            ),
        );
    }
    let re = match regex::Regex::new(&parsed.pattern) {
        Ok(re) => re,
        Err(err) => {
            return ToolExecutionResult::error("BAD_REGEX", err.to_string());
        }
    };
    let base = resolve_search_base(parsed.path.as_deref(), &run_ctx);
    let files = walk_entries(&base, true).await;
    let mut matches: Vec<GrepMatch> = Vec::new();
    for file in files {
        if sensitive_credential_path_reason("", &file).is_some() {
            continue;
        }
        if let Some(include) = &parsed.include {
            let name = file
                .file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned());
            if !glob_match(include, &name) {
                continue;
            }
        }
        if let Ok(meta) = tokio::fs::symlink_metadata(&file).await
            && (meta.len() > MAX_READ_FILE_BYTES
                || meta.file_type().is_symlink()
                || is_windows_reparse_point(&meta))
        {
            continue;
        }
        let Ok(content) = tokio::fs::read_to_string(&file).await else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if re.is_match(line) {
                matches.push(GrepMatch {
                    path: file.display().to_string(),
                    line: (idx + 1) as u64,
                    text: line.chars().take(300).collect(),
                });
                if matches.len() >= MAX_GREP_MATCHES {
                    break;
                }
            }
        }
        if matches.len() >= MAX_GREP_MATCHES {
            break;
        }
    }
    let value = serde_json::to_value(&matches).unwrap_or(Value::Null);
    let text = if matches.is_empty() {
        format!("no matches for {}", parsed.pattern)
    } else {
        matches
            .iter()
            .map(|m| format!("{}:{}:{}", m.path, m.line, m.text))
            .collect::<Vec<_>>()
            .join("\n")
    };
    ToolExecutionResult::success_text(text, value)
}

fn resolve_search_base(raw: Option<&str>, run_ctx: &ToolRunContext) -> PathBuf {
    raw.map(|p| resolve_tool_path(run_ctx, p))
        .or_else(|| run_ctx.cwd.clone().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

async fn walk_entries(base: &Path, files_only: bool) -> Vec<PathBuf> {
    if let Ok(meta) = tokio::fs::symlink_metadata(base).await {
        if meta.file_type().is_symlink() || is_windows_reparse_point(&meta) {
            return Vec::new();
        }
        if files_only && meta.is_file() {
            return vec![base.to_path_buf()];
        }
    }
    let mut out = Vec::new();
    let mut visited = 0_usize;
    let mut stack = vec![(base.to_path_buf(), 0_usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_WALK_DEPTH || visited >= MAX_WALK_ENTRIES {
            continue;
        }
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        let mut collected = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            collected.push(entry);
        }
        collected.sort_by_key(tokio::fs::DirEntry::file_name);
        for entry in collected {
            if visited >= MAX_WALK_ENTRIES {
                break;
            }
            visited = visited.saturating_add(1);
            let path = entry.path();
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if meta.file_type().is_symlink() || is_windows_reparse_point(&meta)
            {
                continue;
            }
            if meta.is_dir() && depth < MAX_WALK_DEPTH {
                stack.push((path.clone(), depth + 1));
            }
            if !files_only || meta.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}
