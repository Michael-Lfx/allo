//! Shared path resolution and durable writes for Office generators.
//!
//! Generators build the package in memory. [`commit_generated_office_bytes`]
//! then checks the package, takes the write-ahead backup, and only afterwards
//! replaces the file. A failed commit leaves the new bytes on disk and the
//! prepared WAL entry for the existing recovery path. A failed atomic write
//! aborts that entry.

use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_core::tools::{GuardedWriteHook, ToolDefinition, ToolSource};
use flowy_agent_core::{ToolCallArgs, ToolExecutionResult, ToolRunContext};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::office_read::MAX_OFFICE_PREVIEW_BYTES;

/// `create_deck`, `create_docx`, and `create_xlsx`.
pub fn is_office_creator(name: &str) -> bool {
    crate::office::lookup(name)
        .is_some_and(|s| matches!(s.kind, crate::office::Kind::Create(_)))
}

/// Text editors plus the Office generators. Verify and publish stay separate.
pub fn is_guarded_file_writer(name: &str) -> bool {
    matches!(name, "write_file" | "edit_file") || uses_output_root(name)
}

pub fn uses_output_root(name: &str) -> bool {
    is_office_creator(name) || crate::office_edit::is_editor(name)
}

pub fn resolve_turn_path(
    cwd: Option<&str>,
    output_root: Option<&Path>,
    raw: &str,
) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Some(output_root) = output_root {
        if let Some(cwd) = cwd {
            let from_cwd = Path::new(cwd).join(path);
            if from_cwd.starts_with(output_root) {
                return from_cwd;
            }
        }
        return output_root.join(path);
    }
    match cwd {
        Some(cwd) => Path::new(cwd).join(path),
        None => path.to_path_buf(),
    }
}

/// Resolve a tool path relative to `output_root` (or `cwd`) and re-check
/// confinement against the resolved path.
pub fn resolve_confined_turn_path(
    cwd: Option<&str>,
    output_root: Option<&Path>,
    raw: &str,
) -> Result<PathBuf, String> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("path must not be empty".to_owned());
    }
    let confinement_root = cwd
        .map(Path::new)
        .or(output_root)
        .ok_or_else(|| "working directory unavailable".to_owned())?;
    let resolved = resolve_turn_path(cwd, output_root, raw);
    let resolved_str = resolved.to_string_lossy();
    if !crate::handle::confined_to(confinement_root, &resolved_str) {
        return Err(format!("path escapes the working directory: {raw}"));
    }
    if let Some(out_root) = output_root
        && !Path::new(raw).is_absolute()
        && !crate::handle::confined_to(out_root, &resolved_str)
    {
        return Err(format!("path escapes the turn output directory: {raw}"));
    }
    Ok(resolved)
}

pub fn reject_disallowed_xml_text(text: &str) -> Result<(), String> {
    if text.chars().any(|ch| !is_allowed_office_xml_char(ch)) {
        return Err(
            "text contains a character that cannot be stored in Office XML"
                .to_owned(),
        );
    }
    Ok(())
}

fn is_allowed_office_xml_char(ch: char) -> bool {
    let code = u32::from(ch);
    code == 0x9
        || code == 0xA
        || (0x20..=0xD7FF).contains(&code)
        || (0xE000..=0xFFFD).contains(&code)
        || (0x1_0000..=0x0010_FFFF).contains(&code)
}

pub fn refuse_linked_overwrite(path: &Path) -> Result<(), String> {
    if crate::handle::has_reserved_device_component(path) {
        return Err("reserved device path refused".to_owned());
    }
    flowy_core::persistence::ensure_no_symlink_components(path)
        .map_err(|error| error.to_string())?;
    if let Ok(meta) = flowy_core::fs::symlink_metadata(path)
        && (!meta.is_file()
            || meta.file_type().is_symlink()
            || flowy_agent_core::tools::is_windows_reparse_point(&meta))
    {
        return Err(
            "refusing to overwrite non-regular or linked file".to_owned()
        );
    }
    Ok(())
}

pub fn require_office_extension(
    path: &Path,
    expected: &str,
) -> Result<(), String> {
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!("path must end with .{expected}"))
    }
}

pub enum OfficeCommitError {
    Backup(String),
    WalCommit(String),
    Persist(String),
}

impl OfficeCommitError {
    pub fn message(&self) -> &str {
        match self {
            Self::Backup(message)
            | Self::WalCommit(message)
            | Self::Persist(message) => message,
        }
    }
}

pub fn commit_generated_office_bytes(
    path: &Path,
    bytes: &[u8],
    guarded_write: Option<&GuardedWriteHook>,
) -> Result<(), OfficeCommitError> {
    commit_generated_office_bytes_with(
        path,
        bytes,
        guarded_write,
        flowy_core::persistence::atomic_write_durable,
    )
}

pub fn commit_generated_office_bytes_with(
    path: &Path,
    bytes: &[u8],
    guarded_write: Option<&GuardedWriteHook>,
    write: impl FnOnce(&Path, &[u8]) -> io::Result<()>,
) -> Result<(), OfficeCommitError> {
    if bytes.len() as u64 > MAX_OFFICE_PREVIEW_BYTES {
        return Err(OfficeCommitError::Persist(format!(
            "generated file exceeds {MAX_OFFICE_PREVIEW_BYTES}-byte read limit"
        )));
    }
    if bytes.len() < 2 || &bytes[..2] != b"PK" {
        return Err(OfficeCommitError::Persist(
            "generated file is not an Office package".to_owned(),
        ));
    }
    let token = match guarded_write {
        Some(begin) => Some(begin(path).map_err(OfficeCommitError::Backup)?),
        None => None,
    };
    if let Err(error) = write(path, bytes) {
        let message = error.to_string();
        if let Some(token) = token
            && let Err(abort_err) = token.abort(&message)
        {
            tracing::warn!(
                target: "flowy.storage",
                path = %path.display(),
                write_error = %message,
                abort_error = %abort_err,
                "office write failed and post-write abort was rejected; preserving prepared WAL entry"
            );
        }
        return Err(OfficeCommitError::Persist(message));
    }
    if let Some(token) = token
        && let Err(reason) = token.commit(bytes)
    {
        return Err(OfficeCommitError::WalCommit(reason));
    }
    Ok(())
}

type Generator = fn(
    bool,
    Value,
    Option<&str>,
    Option<&Path>,
    Option<&GuardedWriteHook>,
) -> ToolExecutionResult;

pub fn generator_tool(
    name: &'static str,
    description: impl Into<String>,
    parameters: Value,
    guarded_write: Option<GuardedWriteHook>,
    execute: Generator,
) -> Arc<ToolDefinition> {
    let format = name.trim_start_matches("create_").to_ascii_uppercase();
    Arc::new(
        ToolDefinition::new(
            name,
            description,
            parameters,
            move |args: ToolCallArgs, context: ToolRunContext| {
                let hook = guarded_write.clone();
                let available = std::env::var(format!("FLOWY_{format}"))
                    .as_deref()
                    != Ok("missing");
                let failure = format!("{format}_FAILED");
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        execute(
                            available,
                            args.arguments,
                            context.cwd.as_deref(),
                            context.output_root.as_deref(),
                            hook.as_ref(),
                        )
                    })
                    .await
                    .unwrap_or_else(|error| {
                        ToolExecutionResult::error(failure, error.to_string())
                    })
                })
            },
        )
        .with_source(ToolSource::Host),
    )
}

pub fn generate<T>(
    extension: &str,
    available: bool,
    cwd: Option<&str>,
    output_root: Option<&Path>,
    hook: Option<&GuardedWriteHook>,
    parse: impl FnOnce() -> Result<(String, T), String>,
    render: impl FnOnce(
        &T,
    ) -> std::ops::ControlFlow<
        ToolExecutionResult,
        (Vec<u8>, Value),
    >,
) -> ToolExecutionResult {
    if !available {
        return ToolExecutionResult::success_text(
            format!(
                "missing: no {extension} generator is available in this environment"
            ),
            json!({"status":"missing","need": format!("{extension} generator")}),
        );
    }
    let (raw, model) = match parse() {
        Ok(parsed) => parsed,
        Err(error) => return ToolExecutionResult::error("INVALID_ARGS", error),
    };
    let path = match resolve_confined_turn_path(cwd, output_root, &raw)
        .and_then(|path| {
            require_office_extension(&path, extension)?;
            refuse_linked_overwrite(&path)?;
            Ok(path)
        }) {
        Ok(path) => path,
        Err(error) => return ToolExecutionResult::error("INVALID_PATH", error),
    };
    let failure = format!("{}_FAILED", extension.to_ascii_uppercase());
    let (bytes, mut details) = match render(&model) {
        std::ops::ControlFlow::Continue(rendered) => rendered,
        std::ops::ControlFlow::Break(response) => return response,
    };
    details["status"] = json!("ready");
    details["path"] = json!(path.display().to_string());
    // Only content reaches the model. Send complete pairs, never truncated values.
    let mut remaining = 8192_usize;
    let mut anchors = Vec::new();
    for item in details["anchors"].as_array().into_iter().flatten() {
        let pair = if extension == "docx" {
            json!({"anchor":item["name"],"value":item["text"]})
        } else {
            item.clone()
        };
        if let Some(left) = remaining.checked_sub(pair.to_string().len() + 1) {
            anchors.push(pair);
            remaining = left;
        }
    }
    if anchors.is_empty() {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "No complete anchor fits the verification message. Include a short title or data cell.",
        );
    }
    if let Err(error) = commit_generated_office_bytes(&path, &bytes, hook) {
        let code = match &error {
            OfficeCommitError::Backup(_) => "BACKUP_FAILED",
            OfficeCommitError::WalCommit(_) => "WAL_COMMIT_FAILED",
            OfficeCommitError::Persist(_) => &failure,
        };
        return ToolExecutionResult::error(code, error.message().to_owned());
    }
    let content = json!({"path":details["path"],"anchors":anchors});
    ToolExecutionResult::success_text(content.to_string(), details)
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use flowy_agent_core::tools::PreparedWriteToken;

    use super::*;

    pub fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("flowy-office-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    pub fn verify_generated(
        path: &str,
        root: &std::path::Path,
        anchors: &[serde_json::Value],
    ) -> serde_json::Value {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let tool = crate::verify::artifact_definition(None, None);
            let ctx = flowy_agent_core::ToolRunContext {
                project_session_id: None,
                signal: flowy_agent_core::CancelToken::new(),
                agent_id: Some("office-verify".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some("sub-office".to_owned()),
                session_origin: flowy_agent_core::SessionOrigin::Home,
                output_root: Some(root.to_path_buf()),
                artifact_delivery_available: true,
            };
            let flowy_agent_core::ToolExecutionResult::Success {
                value, ..
            } = (tool.execute)(
                flowy_agent_core::ToolCallArgs {
                    call_id: "verify-office".to_owned(),
                    name: "verify_artifact".to_owned(),
                    arguments: json!({
                        "path": path,
                        "anchors": anchors,
                    }),
                },
                ctx,
            )
            .await
            else {
                panic!("verify_artifact returned a tool error");
            };
            value
        })
    }

    pub fn path_exists(path: &std::path::Path) -> bool {
        flowy_core::fs::exists(path).expect("stat")
    }

    struct ScriptedToken {
        events: Arc<Mutex<Vec<&'static str>>>,
        commit_error: Option<String>,
    }

    impl PreparedWriteToken for ScriptedToken {
        fn commit(
            self: Box<Self>,
            _written_bytes: &[u8],
        ) -> Result<(), String> {
            self.events.lock().expect("events").push("commit");
            match self.commit_error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }

        fn abort(self: Box<Self>, _reason: &str) -> Result<(), String> {
            self.events.lock().expect("events").push("abort");
            Ok(())
        }
    }

    pub fn hook(
        events: Arc<Mutex<Vec<&'static str>>>,
        commit_error: Option<String>,
    ) -> GuardedWriteHook {
        Arc::new(move |_path| {
            events.lock().expect("events").push("begin");
            Ok(Box::new(ScriptedToken {
                events: Arc::clone(&events),
                commit_error: commit_error.clone(),
            }))
        })
    }

    #[test]
    fn oversized_or_non_package_bytes_do_not_begin_a_write() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let guarded = hook(Arc::clone(&events), None);
        let path = Path::new("report.docx");
        let error = commit_generated_office_bytes_with(
            path,
            b"not-a-package",
            Some(&guarded),
            |_path, _bytes| Ok(()),
        )
        .expect_err("non-package");
        assert!(matches!(error, OfficeCommitError::Persist(_)));
        assert!(events.lock().expect("events").is_empty());
    }

    #[test]
    fn write_failure_aborts_and_commit_failure_preserves_the_entry() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let guarded = hook(Arc::clone(&events), None);
        let path = Path::new("report.docx");
        let bytes = b"PK\x03\x04payload";
        let error = commit_generated_office_bytes_with(
            path,
            bytes,
            Some(&guarded),
            |_path, _bytes| {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, "disk full"))
            },
        )
        .expect_err("write");
        assert!(matches!(error, OfficeCommitError::Persist(_)));
        assert_eq!(
            events.lock().expect("events").as_slice(),
            ["begin", "abort"]
        );

        events.lock().expect("events").clear();
        let guarded = hook(Arc::clone(&events), Some("wal closed".to_owned()));
        let error = commit_generated_office_bytes_with(
            path,
            bytes,
            Some(&guarded),
            |_path, _bytes| Ok(()),
        )
        .expect_err("commit");
        assert!(matches!(error, OfficeCommitError::WalCommit(_)));
        assert_eq!(
            events.lock().expect("events").as_slice(),
            ["begin", "commit"]
        );
    }
}
