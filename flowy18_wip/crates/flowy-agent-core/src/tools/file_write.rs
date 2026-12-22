//! Built-in `write_file` and `edit_file` tools using crash-durable atomic
//! replacement (`flowy_core::persistence::atomic_write_durable_guarded`) and immediate
//! handle release so Windows apps such as Excel are never locked out.

use std::path::PathBuf;
use std::sync::Arc;

use flowy_core::persistence::{
    ReplaceError, atomic_write_durable_guarded, ensure_no_symlink_components,
};
use serde::Deserialize;
use serde_json::json;

use crate::tools::builtin::{
    GuardedWriteHook, has_reserved_device_component, is_windows_reparse_point,
    resolve_tool_path,
};
use crate::tools::file_read::sensitive_credential_path_reason;
use crate::tools::registry::ToolDefinition;
use crate::types::{
    CancelToken, ToolCallArgs, ToolExecutionResult, ToolRunContext,
};

/// Maximum file bytes allowed for in-memory `edit_file`.
const MAX_EDIT_FILE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

pub(super) fn write_file_tool(
    guarded_write: Option<GuardedWriteHook>,
) -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Path of the file to write." },
            "content": { "type": "string", "description": "Full new content of the file." }
        },
        "required": ["path", "content"]
    });
    Arc::new(ToolDefinition::new(
        "write_file",
        "Atomically write a file with the given content, creating parent directories.",
        parameters,
        move |args: ToolCallArgs, run_ctx: ToolRunContext| {
            let guarded_write = guarded_write.clone();
            Box::pin(async move {
                execute_write_file(args, run_ctx, guarded_write).await
            })
        },
    ))
}

pub(super) fn edit_file_tool(
    guarded_write: Option<GuardedWriteHook>,
) -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Path of the file to edit." },
            "old_string": { "type": "string", "description": "Text to find." },
            "new_string": { "type": "string", "description": "Replacement text." },
            "replace_all": { "type": "boolean", "description": "Replace every occurrence (default false)." }
        },
        "required": ["path", "old_string", "new_string"]
    });
    Arc::new(ToolDefinition::new(
        "edit_file",
        "Atomically replace old_string with new_string in a file. Fails when old_string is absent.",
        parameters,
        move |args: ToolCallArgs, run_ctx: ToolRunContext| {
            let guarded_write = guarded_write.clone();
            Box::pin(async move {
                execute_edit_file(args, run_ctx, guarded_write).await
            })
        },
    ))
}

async fn execute_write_file(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
    guarded_write: Option<GuardedWriteHook>,
) -> ToolExecutionResult {
    let parsed: WriteArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ToolExecutionResult::error("INVALID_ARGS", err.to_string());
        }
    };
    let path = resolve_tool_path(&run_ctx, &parsed.path);
    if let Some(err) = validate_write_target(&parsed.path, &path).await {
        return err;
    }
    let byte_len = parsed.content.len();
    match persist_atomically_with_backup(
        path.clone(),
        parsed.content.into_bytes(),
        guarded_write,
        run_ctx.signal,
    )
    .await
    {
        Ok(()) => {
            let value = json!({ "path": path.display().to_string(), "bytes": byte_len });
            ToolExecutionResult::success_text(
                format!("wrote {byte_len} bytes to {}", path.display()),
                value,
            )
        }
        Err((code, msg)) => ToolExecutionResult::error(code, msg),
    }
}

async fn execute_edit_file(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
    guarded_write: Option<GuardedWriteHook>,
) -> ToolExecutionResult {
    let parsed: EditArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ToolExecutionResult::error("INVALID_ARGS", err.to_string());
        }
    };
    if parsed.old_string.is_empty() {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "old_string must not be empty",
        );
    }
    let path = resolve_tool_path(&run_ctx, &parsed.path);
    if has_reserved_device_component(&path) {
        return ToolExecutionResult::error(
            "INVALID_PATH",
            format!("reserved device path refused: {}", path.display()),
        );
    }
    if let Some(reason) = sensitive_credential_path_reason(&parsed.path, &path)
    {
        return ToolExecutionResult::error(
            "SENSITIVE_PATH_BLOCKED",
            format!(
                "refusing to edit sensitive credential path ({reason}): {}",
                path.display()
            ),
        );
    }
    if let Err(reason) = reject_symlink_or_junction_chain(&path) {
        return ToolExecutionResult::error(
            "READ_FAILED",
            format!("refusing symlink path {}: {reason}", path.display()),
        );
    }
    let read_path = path.clone();
    let content = match tokio::task::spawn_blocking(move || {
        match flowy_core::fs::symlink_metadata(&read_path) {
            Ok(meta)
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || is_windows_reparse_point(&meta) =>
            {
                return Err((
                    "READ_FAILED",
                    format!("not a regular file: {}", read_path.display()),
                ));
            }
            Ok(meta) if meta.len() > MAX_EDIT_FILE_BYTES => {
                return Err((
                    "FILE_TOO_LARGE",
                    format!(
                        "cannot edit {}: exceeds {} MiB host edit limit",
                        read_path.display(),
                        MAX_EDIT_FILE_BYTES / (1024 * 1024)
                    ),
                ));
            }
            Err(err) => {
                return Err((
                    "READ_FAILED",
                    format!("cannot read {}: {err}", read_path.display()),
                ));
            }
            Ok(_) => {}
        }
        flowy_core::fs::read_to_string(&read_path).map_err(|err| {
            (
                "READ_FAILED",
                format!("cannot read {}: {err}", read_path.display()),
            )
        })
    })
    .await
    {
        Ok(Ok(content)) => content,
        Ok(Err((code, msg))) => return ToolExecutionResult::error(code, msg),
        Err(err) => {
            return ToolExecutionResult::error(
                "READ_FAILED",
                format!("cannot read {}: {err}", path.display()),
            );
        }
    };
    let updated = match apply_edit_replacement(
        &path,
        &content,
        &parsed.old_string,
        &parsed.new_string,
        parsed.replace_all,
    ) {
        Ok(updated) => updated,
        Err((code, msg)) => return ToolExecutionResult::error(code, msg),
    };

    let byte_len = updated.len();
    match persist_atomically_with_backup(
        path.clone(),
        updated.into_bytes(),
        guarded_write,
        run_ctx.signal,
    )
    .await
    {
        Ok(()) => {
            let value = json!({ "path": path.display().to_string(), "bytes": byte_len });
            ToolExecutionResult::success_text(
                format!("edited {}", path.display()),
                value,
            )
        }
        Err((code, msg)) => ToolExecutionResult::error(code, msg),
    }
}

async fn validate_write_target(
    raw: &str,
    path: &std::path::Path,
) -> Option<ToolExecutionResult> {
    if has_reserved_device_component(path) {
        return Some(ToolExecutionResult::error(
            "INVALID_PATH",
            format!("reserved device path refused: {}", path.display()),
        ));
    }
    if let Some(reason) = sensitive_credential_path_reason(raw, path) {
        return Some(ToolExecutionResult::error(
            "SENSITIVE_PATH_BLOCKED",
            format!(
                "refusing to write sensitive credential path ({reason}): {}",
                path.display()
            ),
        ));
    }
    if let Err(reason) = reject_symlink_or_junction_chain(path) {
        return Some(ToolExecutionResult::error(
            "WRITE_FAILED",
            format!(
                "refusing to write symlink path {}: {reason}",
                path.display()
            ),
        ));
    }
    let probe_path = path.to_path_buf();
    let existing_meta = match tokio::task::spawn_blocking(move || {
        flowy_core::fs::symlink_metadata(probe_path)
    })
    .await
    {
        Ok(meta_result) => meta_result.ok(),
        Err(err) => {
            return Some(ToolExecutionResult::error(
                "WRITE_FAILED",
                format!("failed to inspect write target: {err}"),
            ));
        }
    };
    if let Some(meta) = existing_meta
        && (!meta.is_file()
            || meta.file_type().is_symlink()
            || is_windows_reparse_point(&meta))
    {
        return Some(ToolExecutionResult::error(
            "WRITE_FAILED",
            format!("refusing to write non-regular file: {}", path.display()),
        ));
    }
    None
}

fn reject_symlink_or_junction_chain(
    path: &std::path::Path,
) -> Result<(), String> {
    ensure_no_symlink_components(path).map_err(|err| err.to_string())?;
    #[cfg(windows)]
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() || ancestor.parent().is_none() {
            continue;
        }
        match flowy_core::fs::symlink_metadata(ancestor) {
            Ok(meta) if is_windows_reparse_point(&meta) => {
                let unsafe_link = match flowy_core::fs::read_link(ancestor) {
                    Ok(_) => true,
                    Err(e) => matches!(
                        e.kind(),
                        std::io::ErrorKind::PermissionDenied
                            | std::io::ErrorKind::NotFound
                    ),
                };
                if unsafe_link {
                    return Err(format!(
                        "reparse/junction component '{}'",
                        ancestor.display()
                    ));
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn apply_edit_replacement(
    path: &std::path::Path,
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<String, (&'static str, String)> {
    let occurrences = if replace_all {
        content.matches(old_string).count()
    } else {
        usize::from(content.contains(old_string))
    };
    if occurrences == 0 {
        return Err((
            "NOT_FOUND",
            format!("old_string not found in {}", path.display()),
        ));
    }
    let grown = (content.len() as u64)
        .saturating_sub(
            (occurrences as u64).saturating_mul(old_string.len() as u64),
        )
        .saturating_add(
            (occurrences as u64).saturating_mul(new_string.len() as u64),
        );
    if grown > MAX_EDIT_FILE_BYTES {
        return Err((
            "FILE_TOO_LARGE",
            format!(
                "cannot edit {}: replacement output exceeds {} MiB host edit limit",
                path.display(),
                MAX_EDIT_FILE_BYTES / (1024 * 1024)
            ),
        ));
    }
    Ok(if replace_all {
        content.replace(old_string, new_string)
    } else {
        content.replacen(old_string, new_string, 1)
    })
}

async fn persist_atomically_with_backup(
    path: PathBuf,
    bytes: Vec<u8>,
    guarded_write: Option<GuardedWriteHook>,
    signal: CancelToken,
) -> Result<(), (&'static str, String)> {
    tokio::task::spawn_blocking(move || {
        if signal.is_cancelled() {
            return Err(("CANCELLED", "write cancelled before backup".into()));
        }
        let token = match guarded_write {
            Some(begin) => match begin(&path) {
                Ok(token) => Some(token),
                Err(reason) => return Err(("BACKUP_FAILED", reason)),
            },
            None => None,
        };
        let mut cancelled = false;
        let result = atomic_write_durable_guarded(&path, &bytes, || {
            let fence = token.as_ref().and_then(|token| token.write_fence());
            let permit = fence.and_then(super::WriteFence::permit);
            if signal.is_cancelled() || (fence.is_some() && permit.is_none()) {
                cancelled = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "write cancelled before replacement",
                ));
            }
            Ok(permit)
        });
        if let Err(ReplaceError::NotReplaced(err)) = result {
            let msg = format!("cannot write {}: {err}", path.display());
            if let Some(token) = token
                && let Err(abort_err) = token.abort(&msg)
            {
                tracing::warn!(
                    target: "flowy.storage",
                    path = %path.display(),
                    write_error = %msg,
                    abort_error = %abort_err,
                    "write failed and post-write abort was rejected; preserving prepared WAL entry"
                );
            }
            return Err((if cancelled { "CANCELLED" } else { "WRITE_FAILED" }, msg));
        }
        // Rename won. Record exactly our bytes even if cancellation or a
        // subsequent user save arrived before the WAL commit.
        if let Some(token) = token
            && let Err(reason) = token.commit(&bytes)
        {
            return Err(("WAL_COMMIT_FAILED", reason));
        }
        if let Err(ReplaceError::DirectorySync(err)) = result {
            return Err(("WRITE_FAILED", format!(
                "replaced {} but directory sync failed: {err}", path.display()
            )));
        }
        Ok(())
    })
    .await
    .map_err(|err| ("WRITE_FAILED", format!("write task failed: {err}")))?
}

#[cfg(test)]
mod tests {
    mod fence;

    use std::fs::OpenOptions;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use crate::tools::{
        ToolRegistry, register_builtin_tools,
        register_builtin_tools_with_backup,
    };
    use crate::types::{CancelToken, ToolExecutionResult, ToolRunContext};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("flowy-write-{tag}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ctx(cwd: PathBuf) -> ToolRunContext {
        ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some("agent-1".into()),
            cwd: Some(cwd.display().to_string()),
            todos: None,
            submission_id: None,
            session_origin: crate::session::SessionOrigin::Unknown,
            output_root: None,
            artifact_delivery_available: false,
        }
    }

    #[tokio::test]
    async fn atomic_write_and_edit_release_handle_immediately_for_exclusive_open()
     {
        let dir = TempDir::new("handle-release");
        let file = dir.0.join("nested").join("sheet.csv");
        let reg = ToolRegistry::new();
        register_builtin_tools(&reg);

        let write_res = reg
            .execute(
                "w1".into(),
                "write_file".into(),
                json!({ "path": file.display().to_string(), "content": "a,b\n1,2\n" }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(!write_res.is_error(), "write_file failed: {write_res:?}");

        // Immediately verify exclusive open succeeds (Windows share_mode(0) fails if ANY handle leaks).
        {
            let mut opts = OpenOptions::new();
            opts.read(true).write(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.share_mode(0);
            }
            let exclusive = opts.open(&file);
            assert!(
                exclusive.is_ok(),
                "external exclusive open after write_file must succeed: {exclusive:?}"
            );
        }

        let edit_res = reg
            .execute(
                "e1".into(),
                "edit_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "old_string": "1,2",
                    "new_string": "3,4"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(!edit_res.is_error(), "edit_file failed: {edit_res:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a,b\n3,4\n");

        {
            let mut opts = OpenOptions::new();
            opts.read(true).write(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.share_mode(0);
            }
            assert!(opts.open(&file).is_ok());
        }
    }

    #[tokio::test]
    async fn pre_write_backup_hook_runs_before_mutation_and_fails_closed() {
        let dir = TempDir::new("backup-hook");
        let file = dir.0.join("report.txt");
        std::fs::write(&file, "original").unwrap();

        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured_c = Arc::clone(&captured);
        let ok_reg = ToolRegistry::new();
        register_builtin_tools_with_backup(
            &ok_reg,
            Some(Arc::new(move |p| {
                captured_c
                    .lock()
                    .unwrap()
                    .push(std::fs::read_to_string(p).unwrap_or_default());
                Ok(())
            })),
        );

        let res = ok_reg
            .execute(
                "w-hook".into(),
                "write_file".into(),
                json!({ "path": file.display().to_string(), "content": "updated" }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(!res.is_error());
        assert_eq!(*captured.lock().unwrap(), vec!["original"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "updated");

        // Failing backup hook must abort write without mutating disk.
        let fail_reg = ToolRegistry::new();
        register_builtin_tools_with_backup(
            &fail_reg,
            Some(Arc::new(|_| Err("quota exhausted".into()))),
        );
        let denied = fail_reg
            .execute(
                "w-fail".into(),
                "write_file".into(),
                json!({ "path": file.display().to_string(), "content": "clobbered" }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            matches!(denied, ToolExecutionResult::Error { ref code, .. } if code == "BACKUP_FAILED")
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "updated");
    }

    #[tokio::test]
    async fn write_and_edit_reject_parent_symlink_or_junction_before_io() {
        let dir = TempDir::new("parent-link");
        let outside = TempDir::new("outside");
        let real_file = outside.0.join("secret.txt");
        std::fs::write(&real_file, "untouched").unwrap();

        let link_dir = dir.0.join("escape");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside.0, &link_dir).is_ok();
        #[cfg(windows)]
        let linked = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_dir)
                .arg(&outside.0)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .is_ok_and(|s| s.success())
        };
        assert!(linked, "must create parent symlink or NTFS junction");

        let hook_calls = Arc::new(Mutex::new(0_usize));
        let hook_calls_c = Arc::clone(&hook_calls);
        let reg = ToolRegistry::new();
        register_builtin_tools_with_backup(
            &reg,
            Some(Arc::new(move |_| {
                *hook_calls_c.lock().unwrap() += 1;
                Ok(())
            })),
        );

        let via_link = link_dir.join("secret.txt");
        let w_err = reg
            .execute(
                "w-link".into(),
                "write_file".into(),
                json!({ "path": via_link.display().to_string(), "content": "pwned" }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            matches!(w_err, ToolExecutionResult::Error { ref code, .. } if code == "WRITE_FAILED")
        );
        assert_eq!(
            *hook_calls.lock().unwrap(),
            0,
            "backup hook must not run on symlink parent"
        );

        let e_err = reg
            .execute(
                "e-link".into(),
                "edit_file".into(),
                json!({
                    "path": via_link.display().to_string(),
                    "old_string": "untouched",
                    "new_string": "pwned"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            matches!(e_err, ToolExecutionResult::Error { ref code, .. } if code == "READ_FAILED")
        );
        assert_eq!(*hook_calls.lock().unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&real_file).unwrap(), "untouched");
    }

    #[tokio::test]
    async fn write_and_edit_support_windows_extended_deep_paths_and_keep_guards()
     {
        use flowy_core::persistence::windows_extended_path;

        let dir = TempDir::new("deep-write");
        let mut deep_dir = dir.0.clone();
        for i in 0..8 {
            deep_dir.push(format!("seg_{i}_123456789012345678901234567890"));
        }
        let deep_file = deep_dir.join("notes.txt");
        assert!(
            deep_file.to_string_lossy().len() > 265,
            "test path must exceed 265 chars: {}",
            deep_file.display()
        );

        let reg = ToolRegistry::new();
        register_builtin_tools(&reg);

        // Positive: write_file + edit_file succeed past MAX_PATH without exposing \\?\
        let write_res = reg
            .execute(
                "w-deep".into(),
                "write_file".into(),
                json!({
                    "path": deep_file.display().to_string(),
                    "content": "hello deep world\n"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            !write_res.is_error(),
            "deep write_file failed: {write_res:?}"
        );

        let edit_res = reg
            .execute(
                "e-deep".into(),
                "edit_file".into(),
                json!({
                    "path": deep_file.display().to_string(),
                    "old_string": "deep",
                    "new_string": "extended"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(!edit_res.is_error(), "deep edit_file failed: {edit_res:?}");
        assert_eq!(
            std::fs::read_to_string(windows_extended_path(&deep_file)).unwrap(),
            "hello extended world\n"
        );

        // Hostile: sensitive credential path & directory target at >265 chars still fail closed.
        let deep_secret = deep_dir.join(".ssh").join("id_rsa");
        let blocked = reg
            .execute(
                "w-secret".into(),
                "write_file".into(),
                json!({
                    "path": deep_secret.display().to_string(),
                    "content": "nope"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            matches!(blocked, ToolExecutionResult::Error { ref code, .. } if code == "SENSITIVE_PATH_BLOCKED"),
            "deep sensitive path must be blocked: {blocked:?}"
        );

        let dir_write = reg
            .execute(
                "w-dir".into(),
                "write_file".into(),
                json!({
                    "path": deep_dir.display().to_string(),
                    "content": "nope"
                }),
                ctx(dir.0.clone()),
            )
            .await;
        assert!(
            matches!(dir_write, ToolExecutionResult::Error { ref code, .. } if code == "WRITE_FAILED"),
            "writing over a >265-char directory must fail closed: {dir_write:?}"
        );

        let _ = std::fs::remove_file(windows_extended_path(&deep_file));
        let mut cur = deep_dir.as_path();
        while cur != dir.0.as_path() {
            let _ = std::fs::remove_dir(windows_extended_path(cur));
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
    }
}
