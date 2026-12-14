//! File-change card diff synthesis and timeline tool-target redaction.

use crate::handle::{FileChangeKind, HashMap, HostState, Mutex, Path, lock};

/// Cache key for one tool call: call ids repeat across sessions.
pub(in crate::handle) fn tool_arg_key(session: &str, call_id: &str) -> String {
    format!("{session}\u{1}{call_id}")
}

pub(in crate::handle) struct FileChangeDraft {
    pub(in crate::handle) path: String,
    pub(in crate::handle) kind: FileChangeKind,
    pub(in crate::handle) added: u32,
    pub(in crate::handle) removed: u32,
    pub(in crate::handle) binary: bool,
}

/// Resolve a tool path against the session directory: `write_file` and
/// `edit_file` accept relative paths and resolve them inside the tool, so the
/// raw argument is what reaches this row.
fn resolve_change_path(raw: &str, cwd: &Path) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    Some(absolute.to_string_lossy().into_owned())
}

/// Derive a file-change summary directly from settled `write_file`/`edit_file`
/// tool arguments and the session working directory.
pub(super) fn file_change_from_args(
    value: &serde_json::Value,
    cwd: &Path,
) -> Option<FileChangeDraft> {
    let path = resolve_change_path(value.get("path")?.as_str()?, cwd)?;
    if let (Some(old), Some(new)) = (
        value.get("old_string").and_then(|v| v.as_str()),
        value.get("new_string").and_then(|v| v.as_str()),
    ) {
        let counted = if is_binary(old) || is_binary(new) {
            None
        } else {
            line_delta(old, new)
        };
        let (added, removed) = counted.unwrap_or((0, 0));
        return Some(FileChangeDraft {
            path,
            kind: FileChangeKind::Update,
            added,
            removed,
            binary: counted.is_none(),
        });
    }
    // `write_file` replaces the whole file, so the previous content is not in
    // the arguments; the card reports the written size and no removals.
    let content = value.get("content")?.as_str()?;
    let binary = is_binary(content);
    Some(FileChangeDraft {
        path,
        kind: FileChangeKind::Add,
        added: if binary {
            0
        } else {
            content.lines().count() as u32
        },
        removed: 0,
        binary,
    })
}

/// Build the change row from the cached tool arguments, then drop them.
pub(in crate::handle) fn take_file_change(
    args: &Mutex<HashMap<String, serde_json::Value>>,
    session: &str,
    call_id: &str,
    cwd: &Path,
) -> Option<FileChangeDraft> {
    let value = lock(args).remove(&tool_arg_key(session, call_id))?;
    file_change_from_args(&value, cwd)
}

/// Content carrying a NUL byte is not text; counting its lines is meaningless.
fn is_binary(text: &str) -> bool {
    text.as_bytes().contains(&0)
}

/// Line counts are a hint on the card, so a very large edit is left uncounted
/// instead of spending seconds inside the diff on the turn path.
const MAX_DIFF_BYTES: usize = 200 * 1024;

/// Added and removed line counts for one change; `None` when the edit is too
/// large to count cheaply.
fn line_delta(old: &str, new: &str) -> Option<(u32, u32)> {
    if old.len().saturating_add(new.len()) > MAX_DIFF_BYTES {
        return None;
    }
    use similar::{ChangeTag, TextDiff};
    let mut added = 0u32;
    let mut removed = 0u32;
    for change in TextDiff::from_lines(old, new).iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    Some((added, removed))
}

pub(super) fn timeline_claim_context(
    state: &HostState,
    session: &str,
) -> (String, String, String, String, String) {
    let claim = lock(&state.active_claims)
        .values()
        .find(|c| c.session_id == session)
        .cloned();
    match claim {
        Some(c) => (
            c.receipt_id,
            c.attempt_id,
            c.submission_id,
            c.attribution.origin_message_id.unwrap_or_default(),
            c.attribution.router_session_id.unwrap_or_default(),
        ),
        None => (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    }
}

pub(super) fn redact_tool_target(
    name: &str,
    target: &str,
    args: &serde_json::Value,
) -> String {
    if matches!(name, "powershell" | "bash") {
        let cmd = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if cmd.contains("http://") || cmd.contains("https://") {
            return "shell_http".to_owned();
        }
        return "shell_local".to_owned();
    }
    // Search terms and fetched URLs are user content; keep them out of the
    // timeline log entirely.
    if matches!(name, "web_search" | "web_fetch") {
        return String::new();
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_only =
            authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return format!("{scheme}://{host_only}");
    }
    flowy_agent_core::log_preview(trimmed, 64)
}

#[cfg(test)]
mod redact_tool_target_tests {
    use super::redact_tool_target;
    use serde_json::json;

    #[test]
    fn web_tools_never_log_search_terms_or_urls() {
        let search = json!({ "query": "my private search" });
        assert_eq!(
            redact_tool_target("web_search", "my private search", &search),
            ""
        );
        let fetch = json!({ "url": "https://example.com/a?token=secret" });
        assert_eq!(
            redact_tool_target(
                "web_fetch",
                "https://example.com/a?token=secret",
                &fetch
            ),
            ""
        );
    }

    #[test]
    fn other_tools_keep_their_redacted_targets() {
        let args = json!({ "path": "src/main.rs" });
        assert_eq!(
            redact_tool_target("read_file", "src/main.rs", &args),
            "src/main.rs"
        );
        let url = json!({});
        assert_eq!(
            redact_tool_target("curl", "https://example.com/a?x=1", &url),
            "https://example.com"
        );
    }
}
