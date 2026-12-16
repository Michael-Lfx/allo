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
use crate::types::{
    CancelToken, ToolCallArgs, ToolExecutionResult, ToolRunContext,
};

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
    let matches = walk_entries(&base, false, run_ctx.signal)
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
    let cancel = run_ctx.signal;
    let files = walk_entries(&base, true, cancel.clone()).await;
    let include = parsed.include;
    let matches = tokio::task::spawn_blocking(move || {
        let mut matches: Vec<GrepMatch> = Vec::new();
        for file in files {
            if cancel.is_cancelled() {
                break;
            }
            if sensitive_credential_path_reason("", &file).is_some() {
                continue;
            }
            if let Some(include) = &include {
                let name = file
                    .file_name()
                    .map_or_default(|n| n.to_string_lossy().into_owned());
                if !glob_match(include, &name) {
                    continue;
                }
            }
            if let Ok(meta) = flowy_core::fs::symlink_metadata(&file)
                && (meta.len() > MAX_READ_FILE_BYTES
                    || meta.file_type().is_symlink()
                    || is_windows_reparse_point(&meta))
            {
                continue;
            }
            let Ok(content) = flowy_core::fs::read_to_string(&file) else {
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
        matches
    })
    .await
    .unwrap_or_default();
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

fn strip_trailing_separators(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        normalized.push(component.as_os_str());
    }
    normalized
}

fn resolve_search_base(raw: Option<&str>, run_ctx: &ToolRunContext) -> PathBuf {
    let resolved = raw
        .map(|p| resolve_tool_path(run_ctx, p))
        .or_else(|| run_ctx.cwd.clone().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let cleaned = strip_trailing_separators(&resolved);
    if cleaned.as_os_str().is_empty() {
        resolved
    } else {
        cleaned
    }
}

async fn walk_entries(
    base: &Path,
    files_only: bool,
    cancel: CancelToken,
) -> Vec<PathBuf> {
    let base = base.to_path_buf();
    tokio::task::spawn_blocking(move || {
        walk_entries_blocking(&base, files_only, &cancel)
    })
    .await
    .unwrap_or_default()
}

fn walk_entries_blocking(
    base: &Path,
    files_only: bool,
    cancel: &CancelToken,
) -> Vec<PathBuf> {
    if cancel.is_cancelled() {
        return Vec::new();
    }
    let cleaned = strip_trailing_separators(base);
    let base = if cleaned.as_os_str().is_empty() {
        base
    } else {
        cleaned.as_path()
    };
    if flowy_core::persistence::ensure_no_symlink_components(base).is_err() {
        return Vec::new();
    }
    if let Ok(meta) = flowy_core::fs::symlink_metadata(base) {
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
        if cancel.is_cancelled() {
            break;
        }
        if depth > MAX_WALK_DEPTH || visited >= MAX_WALK_ENTRIES {
            continue;
        }
        let Ok(entries) = flowy_core::fs::read_dir(&dir) else {
            continue;
        };
        let mut collected: Vec<_> = entries.flatten().collect();
        collected.sort_by_key(flowy_core::fs::DirEntry::file_name);
        for entry in collected {
            if cancel.is_cancelled() || visited >= MAX_WALK_ENTRIES {
                break;
            }
            visited = visited.saturating_add(1);
            let path = dir.join(entry.file_name());
            let Ok(meta) = flowy_core::fs::symlink_metadata(&path) else {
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

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    mod windows_junction_tests {
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        use serde_json::json;

        use crate::tools::{ToolRegistry, register_builtin_tools};
        use crate::types::{CancelToken, ToolExecutionResult, ToolRunContext};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        fn scratch_dir(tag: &str) -> PathBuf {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir()
                .join(format!("flowy-search-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        #[tokio::test]
        async fn glob_and_grep_reject_windows_ancestor_ntfs_junction() {
            let ws = scratch_dir("ws");
            let outside = scratch_dir("outside");
            let outside_sub = outside.join("sub");
            std::fs::create_dir_all(&outside_sub).unwrap();
            std::fs::write(outside_sub.join("secret.txt"), "NEEDLE_SECRET")
                .unwrap();

            let real_sub = ws.join("real").join("sub");
            std::fs::create_dir_all(&real_sub).unwrap();
            std::fs::write(real_sub.join("ok.txt"), "NEEDLE_SAFE").unwrap();

            let junc = ws.join("junc");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junc)
                .arg(&outside)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .expect("invoke mklink /J");
            assert!(status.success(), "mklink /J must succeed");

            let reg = ToolRegistry::new();
            register_builtin_tools(&reg);
            let ctx = || ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("agent-1".into()),
                cwd: Some(ws.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            };

            // Positive: real/sub matches normally.
            let glob_ok = reg
                .execute(
                    "c1".into(),
                    "glob".into(),
                    json!({ "pattern": "*.txt", "path": "real/sub" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: gv, .. } = glob_ok else {
                panic!("expected glob success");
            };
            assert_eq!(gv["count"], 1);

            let grep_ok = reg
                .execute(
                    "c2".into(),
                    "grep".into(),
                    json!({ "pattern": "NEEDLE_SAFE", "path": "real/sub" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: rv, .. } = grep_ok else {
                panic!("expected grep success");
            };
            assert_eq!(rv.as_array().map(Vec::len), Some(1));

            // Hostile: junc/sub, junc/, and junc\ fail closed (zero files/matches leaked).
            for hostile_path in ["junc/sub", "junc/", r"junc\"] {
                let glob_blocked = reg
                    .execute(
                        "c3".into(),
                        "glob".into(),
                        json!({ "pattern": "**/*.txt", "path": hostile_path }),
                        ctx(),
                    )
                    .await;
                let ToolExecutionResult::Success { value: gbv, .. } =
                    glob_blocked
                else {
                    panic!("expected empty glob result for {hostile_path}");
                };
                assert_eq!(
                    gbv["count"], 0,
                    "glob leaked matches for {hostile_path}: {gbv}"
                );

                let grep_blocked = reg
                    .execute(
                        "c4".into(),
                        "grep".into(),
                        json!({ "pattern": "NEEDLE_SECRET", "path": hostile_path }),
                        ctx(),
                    )
                    .await;
                let ToolExecutionResult::Success { value: rbv, .. } =
                    grep_blocked
                else {
                    panic!("expected empty grep result for {hostile_path}");
                };
                assert_eq!(
                    rbv.as_array().map(Vec::len),
                    Some(0),
                    "grep leaked matches for {hostile_path}: {rbv}"
                );
            }

            let _ = std::fs::remove_dir(&junc);
            let _ = std::fs::remove_dir_all(&ws);
            let _ = std::fs::remove_dir_all(&outside);
        }
    }

    #[cfg(windows)]
    mod windows_long_path_tests {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        use serde_json::json;

        use crate::tools::{ToolRegistry, register_builtin_tools};
        use crate::types::{CancelToken, ToolExecutionResult, ToolRunContext};

        struct CleanupDir(PathBuf);

        impl Drop for CleanupDir {
            fn drop(&mut self) {
                let _ = flowy_core::fs::remove_dir_all(&self.0);
            }
        }

        fn make_root() -> CleanupDir {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "flowy-search-long-{}-{seq}",
                std::process::id()
            ));
            let _ = flowy_core::fs::remove_dir_all(&root);
            flowy_core::fs::create_dir_all(&root).unwrap();
            CleanupDir(root)
        }

        #[tokio::test]
        async fn glob_and_grep_succeed_past_265_chars_without_verbatim_prefix()
        {
            let root = make_root();
            let mut deep_dir = root.0.clone();
            for idx in 0..6 {
                deep_dir.push(format!(
                    "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                ));
            }
            let target = deep_dir.join("needle_target.txt");
            assert!(
                target.to_string_lossy().len() > 265,
                "expected path > 265 chars, got {}",
                target.to_string_lossy().len()
            );
            flowy_core::fs::create_dir_all(&deep_dir).unwrap();
            flowy_core::fs::write(
                &target,
                "alpha\nLONG_PATH_NEEDLE_42\nomega\n",
            )
            .unwrap();

            let expected_rel = target
                .strip_prefix(&root.0)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");

            let reg = ToolRegistry::new();
            register_builtin_tools(&reg);
            let ctx = || ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("agent-1".into()),
                cwd: Some(root.0.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            };

            let glob_res = reg
                .execute(
                    "lp1".into(),
                    "glob".into(),
                    json!({ "pattern": "**/*.txt" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: gv, .. } = glob_res
            else {
                panic!("expected glob success for >265-char path");
            };
            assert_eq!(gv["count"], 1, "unexpected glob result: {gv}");
            let matched = gv["matches"][0].as_str().unwrap();
            assert!(
                !matched.starts_with(r"\\?\"),
                "glob leaked verbatim prefix: {matched}"
            );
            assert_eq!(matched, expected_rel);

            let grep_res = reg
                .execute(
                    "lp2".into(),
                    "grep".into(),
                    json!({ "pattern": "LONG_PATH_NEEDLE_42" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: rv, .. } = grep_res
            else {
                panic!("expected grep success for >265-char path");
            };
            let hits = rv.as_array().unwrap();
            assert_eq!(hits.len(), 1, "unexpected grep result: {rv}");
            let hit_path = hits[0]["path"].as_str().unwrap();
            assert!(
                !hit_path.starts_with(r"\\?\"),
                "grep leaked verbatim prefix: {hit_path}"
            );
            assert!(hit_path.ends_with("needle_target.txt"));
            assert_eq!(hits[0]["line"], 2);

            let deep_glob = reg
                .execute(
                    "lp3".into(),
                    "glob".into(),
                    json!({
                        "pattern": "*.txt",
                        "path": deep_dir.display().to_string(),
                    }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: dgv, .. } = deep_glob
            else {
                panic!("expected glob success with >265-char base dir");
            };
            assert_eq!(
                dgv["count"], 1,
                "unexpected deep-base glob result: {dgv}"
            );
            assert_eq!(dgv["matches"][0].as_str(), Some("needle_target.txt"));
        }
    }

    #[cfg(unix)]
    mod unix_symlink_tests {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        use serde_json::json;

        use crate::tools::{ToolRegistry, register_builtin_tools};
        use crate::types::{CancelToken, ToolExecutionResult, ToolRunContext};

        fn scratch_dir(tag: &str) -> PathBuf {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "flowy-search-unix-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        #[tokio::test]
        async fn glob_and_grep_reject_unix_dir_symlink_with_trailing_slash() {
            let ws = scratch_dir("ws");
            let outside = scratch_dir("outside");
            std::fs::write(outside.join("secret.txt"), "NEEDLE_SECRET")
                .unwrap();
            let link = ws.join("link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();

            let reg = ToolRegistry::new();
            register_builtin_tools(&reg);
            let ctx = || ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("agent-1".into()),
                cwd: Some(ws.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            };

            let glob_res = reg
                .execute(
                    "u1".into(),
                    "glob".into(),
                    json!({ "pattern": "**/*.txt", "path": "link/" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: gv, .. } = glob_res
            else {
                panic!("expected empty glob result");
            };
            assert_eq!(gv["count"], 0);

            let grep_res = reg
                .execute(
                    "u2".into(),
                    "grep".into(),
                    json!({ "pattern": "NEEDLE_SECRET", "path": "link/" }),
                    ctx(),
                )
                .await;
            let ToolExecutionResult::Success { value: rv, .. } = grep_res
            else {
                panic!("expected empty grep result");
            };
            assert_eq!(rv.as_array().map(Vec::len), Some(0));

            let _ = std::fs::remove_dir_all(&ws);
            let _ = std::fs::remove_dir_all(&outside);
        }
    }
}
