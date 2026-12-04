//! Workspace target candidate discovery, verification, and single-file write locks
//! for ambiguous same-basename file disambiguation (Batch 2).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use flowy_agent_core::tools::is_windows_reparse_point;
use flowy_agent_core::types::{Message, Role};
use flowy_agent_core::{
    ContentBlock, ScopedFileEditLock, WorkspaceTargetCandidate,
};

const CANDIDATE_PREFIX: &str = "file:";
const MAX_HASH_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SCAN_DEPTH: usize = 8;
const MAX_SCAN_ENTRIES: usize = 2048;

#[must_use]
pub(super) fn is_candidate_id(oid: &str) -> bool {
    oid.starts_with(CANDIDATE_PREFIX)
}

#[must_use]
fn make_candidate_id(rel_path: &str) -> String {
    let key = if cfg!(windows) {
        rel_path.to_ascii_lowercase()
    } else {
        rel_path.to_owned()
    };
    let digest = crate::delivery::hash_bytes(key.as_bytes());
    format!("{CANDIDATE_PREFIX}{}", &digest[..16])
}

#[must_use]
pub(super) fn rel_paths_equal(a: &str, b: &str) -> bool {
    let na = a.trim().replace('\\', "/");
    let nb = b.trim().replace('\\', "/");
    if cfg!(windows) {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}

fn check_no_internal_reparse(
    workspace_root: &Path,
    rel: &Path,
) -> Result<(), &'static str> {
    let root_meta = fs::symlink_metadata(workspace_root)
        .map_err(|_| "notice.target_changed_reselect")?;
    if root_meta.file_type().is_symlink()
        || is_windows_reparse_point(&root_meta)
    {
        return Err("notice.target_changed_reselect");
    }
    let mut cursor = workspace_root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                cursor.push(part);
                let meta = fs::symlink_metadata(&cursor)
                    .map_err(|_| "notice.target_changed_reselect")?;
                if meta.file_type().is_symlink()
                    || is_windows_reparse_point(&meta)
                {
                    return Err("notice.target_changed_reselect");
                }
            }
            Component::CurDir => {}
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err("notice.target_changed_reselect");
            }
        }
    }
    Ok(())
}

/// Verify that `raw` resolves inside `workspace_root` to a non-symlink regular
/// file (rejecting symlinks/reparse points, missing files, directories, and
/// oversized payloads) and compute its relative path and SHA-256 digest.
pub(super) fn verify_workspace_regular_file(
    workspace_root: &Path,
    raw: &str,
    origin_message_id: Option<&str>,
) -> Result<WorkspaceTargetCandidate, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || flowy_agent_core::tools::has_reserved_device_component(Path::new(
            trimmed,
        ))
        || !super::guards::confined_to(workspace_root, trimmed)
    {
        return Err("notice.target_changed_reselect");
    }
    let canon_root = fs::canonicalize(workspace_root)
        .map_err(|_| "notice.target_changed_reselect")?;
    let abs_input = if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        workspace_root.join(trimmed)
    };
    let canon_file = fs::canonicalize(&abs_input)
        .map_err(|_| "notice.target_changed_reselect")?;
    let rel = canon_file
        .strip_prefix(&canon_root)
        .map_err(|_| "notice.target_changed_reselect")?;
    check_no_internal_reparse(&canon_root, rel)?;
    let meta = fs::symlink_metadata(&canon_file)
        .map_err(|_| "notice.target_changed_reselect")?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || is_windows_reparse_point(&meta)
        || meta.len() > MAX_HASH_FILE_BYTES
    {
        return Err("notice.target_changed_reselect");
    }
    let bytes =
        fs::read(&canon_file).map_err(|_| "notice.target_changed_reselect")?;
    let sha256 = crate::delivery::hash_bytes(&bytes);
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    let rel_path = rel.to_string_lossy().replace('\\', "/");
    if rel_path.is_empty() {
        return Err("notice.target_changed_reselect");
    }
    Ok(WorkspaceTargetCandidate {
        candidate_id: make_candidate_id(&rel_path),
        rel_path,
        sha256,
        byte_len: meta.len(),
        modified_ms,
        origin_message_id: origin_message_id.map(str::to_owned),
    })
}

/// Re-validate a persisted [`ScopedFileEditLock`] against the current disk
/// target before resume dispatch or write tool execution.
pub(super) fn revalidate_target_lock(
    lock: &ScopedFileEditLock,
) -> Result<(), &'static str> {
    let current = verify_workspace_regular_file(
        &lock.workspace_root,
        &lock.rel_path,
        lock.origin_message_id.as_deref(),
    )?;
    if !rel_paths_equal(&current.rel_path, &lock.rel_path) {
        return Err("notice.target_changed_reselect");
    }
    if !current.sha256.eq_ignore_ascii_case(&lock.expected_sha256) {
        return Err("notice.target_changed_reselect");
    }
    Ok(())
}

/// Extract bare filenames (without `/` or `\`) referenced in `text`, skipping
/// URLs and version numbers. Used to detect potential same-basename file
/// ambiguity inside the workspace.
#[must_use]
pub(super) fn extract_bare_filenames(text: &str) -> Vec<String> {
    const KNOWN_EXTS: &[&str] = &[
        "md", "txt", "json", "yaml", "yml", "toml", "csv", "tsv", "xml",
        "html", "htm", "css", "js", "jsx", "ts", "tsx", "rs", "py", "sql",
        "ini", "conf", "cfg", "log", "env", "sh", "ps1", "bat",
    ];
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();

    // Scan contiguous ASCII identifier/filename tokens inside prose (handles
    // both spaced `"把 report.md 的"` and unspaced Chinese `"把report.md的"`).
    let bytes = text.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() {
        let is_ascii_fname_char = |b: u8| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
        };
        if is_ascii_fname_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ascii_fname_char(bytes[i]) {
                i += 1;
            }
            let preceded_by_url_or_path =
                start > 0 && matches!(bytes[start - 1], b'/' | b'\\' | b':');
            let followed_by_url_or_path =
                i < bytes.len() && matches!(bytes[i], b'/' | b'\\');
            if !preceded_by_url_or_path && !followed_by_url_or_path {
                let token = &text[start..i];
                if let Some((stem, ext)) = token.rsplit_once('.')
                    && !stem.is_empty()
                    && !stem.starts_with('.')
                    && KNOWN_EXTS
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                {
                    let lower = token.to_ascii_lowercase();
                    if seen.insert(lower) {
                        found.push(token.to_owned());
                    }
                }
            }
        } else if let Some(ch) = text[i..].chars().next() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    // Also pick up whitespace/punctuation-delimited non-ASCII filenames (e.g. `报告.md`).
    for raw in text.split(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"'
                    | '`'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | '，'
                    | '。'
                    | '；'
                    | ';'
                    | '：'
                    | ':'
                    | '、'
            )
    }) {
        let token = raw.trim();
        if token.is_empty()
            || token.contains('/')
            || token.contains('\\')
            || token.starts_with("http")
        {
            continue;
        }
        if let Some((stem, ext)) = token.rsplit_once('.')
            && !stem.is_empty()
            && !stem.starts_with('.')
            && KNOWN_EXTS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        {
            let lower = token.to_ascii_lowercase();
            if seen.insert(lower) {
                found.push(token.to_owned());
            }
        }
    }
    found
}

/// Returns `true` when `text` expresses modification/write intent rather than
/// pure read-only inspection.
#[must_use]
pub(super) fn prompt_has_edit_intent(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CJK_EDIT: &[&str] = &[
        "改",
        "修改",
        "更改",
        "更新",
        "编辑",
        "替换",
        "重写",
        "写入",
        "删除",
        "重命名",
        "调整",
        "修正",
        "补全",
        "追加",
    ];
    const EN_EDIT: &[&str] = &[
        "edit", "modify", "update", "change", "replace", "rewrite", "fix",
        "rename", "patch", "write", "remove", "delete", "append",
    ];
    CJK_EDIT.iter().any(|kw| text.contains(kw))
        || EN_EDIT.iter().any(|kw| lower.contains(kw))
}

/// Safely walk `workspace_root` (bounded depth and entry count, skipping
/// symlinks/reparse points and vendor folders) for regular files whose basename
/// matches one of `basenames`.
#[must_use]
pub(super) fn scan_workspace_candidates_for_names(
    workspace_root: &Path,
    basenames: &[String],
    origin_message_id: Option<&str>,
) -> Vec<WorkspaceTargetCandidate> {
    if basenames.is_empty() || !workspace_root.is_dir() {
        return Vec::new();
    }
    let Ok(canon_root) = fs::canonicalize(workspace_root) else {
        return Vec::new();
    };
    let Ok(root_meta) = fs::symlink_metadata(&canon_root) else {
        return Vec::new();
    };
    if root_meta.file_type().is_symlink()
        || is_windows_reparse_point(&root_meta)
    {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut visited = 0_usize;
    let mut stack = vec![(canon_root.clone(), 0_usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_SCAN_DEPTH || visited >= MAX_SCAN_ENTRIES {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut sorted: Vec<fs::DirEntry> =
            entries.filter_map(Result::ok).collect();
        sorted.sort_by_key(fs::DirEntry::file_name);
        for entry in sorted {
            if visited >= MAX_SCAN_ENTRIES {
                break;
            }
            visited = visited.saturating_add(1);
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || is_windows_reparse_point(&meta)
            {
                continue;
            }
            if meta.is_dir() {
                if depth < MAX_SCAN_DEPTH
                    && !matches!(
                        name_str.as_ref(),
                        ".git" | "node_modules" | "target" | ".worktrees"
                    )
                {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if meta.is_file()
                && basenames
                    .iter()
                    .any(|wanted| name_str.eq_ignore_ascii_case(wanted))
                && let Ok(rel) = path.strip_prefix(&canon_root)
                && let Ok(cand) = verify_workspace_regular_file(
                    &canon_root,
                    &rel.to_string_lossy(),
                    origin_message_id,
                )
            {
                out.push(cand);
            }
        }
    }
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

/// Extract and verify candidate workspace files reported by a `ReadOnly` Worker
/// (`glob` / `grep` / `read_file`) inside its latest `submission_id` slice.
#[must_use]
pub(super) fn extract_candidates_from_readonly_messages(
    workspace_root: &Path,
    messages: &[Message],
    submission_id: Option<&str>,
    origin_message_id: Option<&str>,
) -> Vec<WorkspaceTargetCandidate> {
    let slice = match submission_id {
        Some(sub) => {
            if let Some(start) = messages
                .iter()
                .rposition(|m| m.role == Role::User && m.id == sub)
            {
                &messages[start..]
            } else {
                &[][..]
            }
        }
        None => messages,
    };

    let mut read_tools: BTreeSet<String> = BTreeSet::new();
    let mut raw_paths: Vec<String> = Vec::new();
    for msg in slice {
        for block in &msg.content {
            match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } if matches!(name.as_str(), "read_file" | "glob" | "grep") => {
                    read_tools.insert(id.clone());
                    if name == "read_file"
                        && let Ok(parsed) =
                            serde_json::from_str::<serde_json::Value>(arguments)
                        && let Some(p) =
                            parsed.get("path").and_then(|v| v.as_str())
                    {
                        raw_paths.push(p.to_owned());
                    }
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    ..
                } if *is_error != Some(true)
                    && read_tools.contains(tool_call_id) =>
                {
                    for inner in content {
                        if let Some(text) = inner.as_text() {
                            collect_paths_from_tool_output(
                                text,
                                &mut raw_paths,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut dedup: BTreeMap<String, WorkspaceTargetCandidate> = BTreeMap::new();
    for raw in raw_paths {
        if let Ok(cand) = verify_workspace_regular_file(
            workspace_root,
            &raw,
            origin_message_id,
        ) {
            dedup.entry(cand.candidate_id.clone()).or_insert(cand);
        }
    }
    let mut out: Vec<WorkspaceTargetCandidate> = dedup.into_values().collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

fn collect_paths_from_tool_output(content: &str, out: &mut Vec<String>) {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(content) {
        match val {
            serde_json::Value::Object(map) => {
                if let Some(p) = map.get("path").and_then(|v| v.as_str()) {
                    out.push(p.to_owned());
                }
                for key in ["files", "matches", "paths"] {
                    if let Some(arr) = map.get(key).and_then(|v| v.as_array()) {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                out.push(s.to_owned());
                            } else if let Some(s) =
                                item.get("path").and_then(|v| v.as_str())
                            {
                                out.push(s.to_owned());
                            }
                        }
                    }
                }
                return;
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        out.push(s.to_owned());
                    }
                }
                return;
            }
            _ => {}
        }
    }
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // `grep` output often uses `path:line:text`, `glob` emits 1 path/line.
        let path_part = match trimmed.split_once(':') {
            Some((prefix, rest))
                if rest.split_once(':').is_some_and(|(num, _)| {
                    num.trim().parse::<u64>().is_ok()
                }) =>
            {
                prefix.trim()
            }
            _ => trimmed,
        };
        if !path_part.is_empty() && !path_part.contains('\n') {
            out.push(path_part.to_owned());
        }
    }
}

/// Pick the first basename group containing `>= 2` distinct valid candidates
/// (prioritizing basenames explicitly named in `prompt`).
#[must_use]
pub(super) fn find_ambiguous_candidate_group(
    candidates: &[WorkspaceTargetCandidate],
    prompt: Option<&str>,
) -> Option<(String, Vec<WorkspaceTargetCandidate>)> {
    let mut groups: BTreeMap<String, Vec<WorkspaceTargetCandidate>> =
        BTreeMap::new();
    for cand in candidates {
        let Some(basename) = Path::new(&cand.rel_path)
            .file_name()
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        let key = basename.to_ascii_lowercase();
        let entry = groups.entry(key).or_default();
        if !entry
            .iter()
            .any(|existing| rel_paths_equal(&existing.rel_path, &cand.rel_path))
        {
            entry.push(cand.clone());
        }
    }
    if let Some(prompt_text) = prompt {
        for name in extract_bare_filenames(prompt_text) {
            let key = name.to_ascii_lowercase();
            if let Some(group) = groups.get(&key)
                && group.len() >= 2
            {
                return Some((name, group.clone()));
            }
        }
    }
    groups.into_iter().find_map(|(_, group)| {
        if group.len() >= 2 {
            let label = Path::new(&group[0].rel_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&group[0].rel_path)
                .to_owned();
            Some((label, group))
        } else {
            None
        }
    })
}

/// Build the host [`flowy_agent_core::tools::ToolGuard`] that locks a
/// single-file edit Worker strictly to the confirmed target path and initial
/// pre-write digest, forbidding shell commands, unconfirmed sibling writes,
/// and replay overwrites.
pub(super) fn build_scoped_target_guard(
    lock: ScopedFileEditLock,
) -> flowy_agent_core::tools::ToolGuard {
    Arc::new(move |args| {
        if matches!(
            args.name.as_str(),
            "read_file" | "glob" | "grep" | "list_dir" | "find_files" | "ls"
        ) {
            return None;
        }
        if !matches!(args.name.as_str(), "edit_file" | "write_file") {
            return Some(format!(
                "TARGET_SCOPE_TOO_BROAD: notice.target_scope_too_broad (confirmed single-file scope locks edits strictly to `{}`; shell commands and extra tools are disabled — stop and ask the user to confirm broader scope)",
                lock.rel_path
            ));
        }
        let Some(raw_path) = args
            .arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
        else {
            return Some(format!(
                "TARGET_LOCK_VIOLATION: writes are restricted strictly to `{}`",
                lock.rel_path
            ));
        };
        let Ok(verified) = verify_workspace_regular_file(
            &lock.workspace_root,
            raw_path,
            lock.origin_message_id.as_deref(),
        ) else {
            return Some(format!(
                "TARGET_CHANGED_RESELECT: notice.target_changed_reselect (target `{}` is missing, moved, or unsafe)",
                lock.rel_path
            ));
        };
        if !rel_paths_equal(&verified.rel_path, &lock.rel_path) {
            return Some(format!(
                "TARGET_LOCK_VIOLATION: writes are strictly locked to `{}` (refused unconfirmed target `{}`)",
                lock.rel_path, verified.rel_path
            ));
        }
        if !verified.sha256.eq_ignore_ascii_case(&lock.expected_sha256) {
            return Some(format!(
                "TARGET_CHANGED_RESELECT: notice.target_changed_reselect (`{}` changed on disk since user selection or was already modified)",
                lock.rel_path
            ));
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flowy-target-scope-{tag}-{}",
            crate::handle::next_stamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extract_bare_filenames_handles_unspaced_cjk_and_skips_qualified_paths() {
        let extracted = extract_bare_filenames(
            "把report.md的日期改成10月，另外别动 docs/report.md 和 https://example.com/a.md 以及 v1.2 或 报告.md",
        );
        assert_eq!(extracted, vec!["report.md", "报告.md"]);
        assert!(prompt_has_edit_intent("把report.md的日期改成10月"));
        assert!(!prompt_has_edit_intent("查看 report.md 里的 9 月总结"));
    }

    #[test]
    fn verify_workspace_regular_file_enforces_confinement_and_revalidation() {
        let ws = scratch_ws("verify");
        let docs = ws.join("docs");
        fs::create_dir_all(&docs).unwrap();
        let report = docs.join("report.md");
        fs::write(&report, "9月版本\n").unwrap();

        assert!(
            verify_workspace_regular_file(&ws, "../outside.md", None).is_err()
        );
        assert!(verify_workspace_regular_file(&ws, "docs", None).is_err());
        assert!(
            verify_workspace_regular_file(&ws, "docs/missing.md", None)
                .is_err()
        );

        let verified =
            verify_workspace_regular_file(&ws, "docs/report.md", Some("m-1"))
                .expect("relative regular workspace file");
        assert_eq!(verified.rel_path, "docs/report.md");
        assert!(is_candidate_id(&verified.candidate_id));

        #[cfg(windows)]
        {
            let with_backslash =
                verify_workspace_regular_file(&ws, "docs\\report.md", None)
                    .expect("Windows path with backslash separator");
            assert_eq!(with_backslash.rel_path, verified.rel_path);
            assert_eq!(with_backslash.sha256, verified.sha256);
        }

        let lock = ScopedFileEditLock {
            rel_path: verified.rel_path,
            expected_sha256: verified.sha256,
            workspace_root: ws.clone(),
            card_id: Some("card-1".into()),
            origin_message_id: Some("m-1".into()),
        };
        assert_eq!(revalidate_target_lock(&lock), Ok(()));

        // Mutating content breaks pre-write SHA-256 verification.
        fs::write(&report, "10月版本\n").unwrap();
        assert_eq!(
            revalidate_target_lock(&lock),
            Err("notice.target_changed_reselect")
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn build_scoped_target_guard_locks_target_sha256_and_rejects_shell_or_siblings()
     {
        let ws = scratch_ws("guard");
        fs::create_dir_all(ws.join("docs")).unwrap();
        fs::create_dir_all(ws.join("archive")).unwrap();
        fs::write(ws.join("docs/report.md"), "before").unwrap();
        fs::write(ws.join("archive/report.md"), "untouched").unwrap();

        let verified =
            verify_workspace_regular_file(&ws, "docs/report.md", None).unwrap();
        let guard = build_scoped_target_guard(ScopedFileEditLock {
            rel_path: verified.rel_path.clone(),
            expected_sha256: verified.sha256,
            workspace_root: ws.clone(),
            card_id: Some("card-g".into()),
            origin_message_id: None,
        });

        let read_call = flowy_agent_core::types::ToolCallArgs {
            call_id: "tc-read".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({ "path": "archive/report.md" }),
        };
        assert_eq!(guard(&read_call), None);

        let shell_call = flowy_agent_core::types::ToolCallArgs {
            call_id: "tc-shell".into(),
            name: "powershell".into(),
            arguments: serde_json::json!({ "command": "dir" }),
        };
        assert!(
            guard(&shell_call)
                .unwrap()
                .contains("notice.target_scope_too_broad")
        );

        let wrong_file = flowy_agent_core::types::ToolCallArgs {
            call_id: "tc-wrong".into(),
            name: "edit_file".into(),
            arguments: serde_json::json!({ "path": "archive/report.md" }),
        };
        assert!(
            guard(&wrong_file)
                .unwrap()
                .contains("TARGET_LOCK_VIOLATION")
        );

        let valid_target = flowy_agent_core::types::ToolCallArgs {
            call_id: "tc-valid".into(),
            name: "edit_file".into(),
            arguments: serde_json::json!({ "path": "docs/report.md" }),
        };
        assert_eq!(guard(&valid_target), None);

        // Once the file is written once, replay overwrite is blocked until re-confirmed.
        fs::write(ws.join("docs/report.md"), "after").unwrap();
        assert!(
            guard(&valid_target)
                .unwrap()
                .contains("notice.target_changed_reselect")
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn extract_candidates_from_readonly_messages_respects_submission_slice() {
        use flowy_agent_core::MessageSource;

        let ws = scratch_ws("slice");
        fs::create_dir_all(ws.join("docs")).unwrap();
        fs::create_dir_all(ws.join("archive")).unwrap();
        fs::write(ws.join("docs/report.md"), "a").unwrap();
        fs::write(ws.join("archive/report.md"), "b").unwrap();
        fs::write(ws.join("docs/stale.md"), "old").unwrap();

        let messages = vec![
            Message {
                id: "sub-old".into(),
                role: Role::User,
                source: MessageSource::User,
                content: vec![ContentBlock::text("old")],
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "m-old-call".into(),
                role: Role::Assistant,
                source: MessageSource::Model {
                    provider: "mock".into(),
                    model: "mock".into(),
                },
                content: vec![ContentBlock::ToolCall {
                    id: "tc-old".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({ "path": "docs/stale.md" })
                        .to_string(),
                }],
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "sub-new".into(),
                role: Role::User,
                source: MessageSource::User,
                content: vec![ContentBlock::text("new")],
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "m-glob-call".into(),
                role: Role::Assistant,
                source: MessageSource::Model {
                    provider: "mock".into(),
                    model: "mock".into(),
                },
                content: vec![ContentBlock::ToolCall {
                    id: "tc-glob".into(),
                    name: "glob".into(),
                    arguments: serde_json::json!({ "pattern": "**/report.md" })
                        .to_string(),
                }],
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "m-glob-res".into(),
                role: Role::User,
                source: MessageSource::Tool {
                    tool: "glob".into(),
                },
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "tc-glob".into(),
                    content: vec![ContentBlock::text(
                        serde_json::json!({
                            "matches": ["docs/report.md", "archive/report.md"]
                        })
                        .to_string(),
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ];

        let cands = extract_candidates_from_readonly_messages(
            &ws,
            &messages,
            Some("sub-new"),
            Some("u-orig"),
        );
        let rels: Vec<&str> =
            cands.iter().map(|c| c.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["archive/report.md", "docs/report.md"]);

        let _ = fs::remove_dir_all(&ws);
    }
}
