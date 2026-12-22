//! Thin built-in tool registry and shared path safety predicates.
//!
//! Delegates individual tool implementations to focused domain modules:
//! `file_read`, `file_write`, `file_search`, and `todo_list`.

use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

use crate::tools::file_read::read_file_tool;
use crate::tools::file_search::{glob_tool, grep_tool};
use crate::tools::file_write::{edit_file_tool, write_file_tool};
use crate::tools::registry::ToolRegistry;
use crate::tools::todo_list::todo_write_tool;
use crate::types::ToolRunContext;

/// Optional host hook invoked before `write_file` / `edit_file` mutates a path
/// (e.g. to snapshot existing bytes into immutable CAS + WAL).
pub type PreWriteBackupHook =
    Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// Optional host hook invoked after a guarded write succeeds or fails.
///
/// Receives `Ok(bytes)` to commit `after_sha256` or `Err(reason)` to abort the
/// prepared `mutation_wal` entry without desyncing pending sequence queues.
pub type PostWriteCommitHook =
    Arc<dyn Fn(&Path, Result<&[u8], &str>) -> Result<(), String> + Send + Sync>;

/// RAII write-transaction token returned by [`GuardedWriteHook`] before
/// `write_file` or `edit_file` mutates a file on disk.
///
/// Implementations hold any cross-process shared writer lock directly on the
/// blocking write frame so completion or panic unwind always releases it.
pub trait PreparedWriteToken: Send {
    /// Attempt whose revocation must serialize with the final file replacement.
    fn write_fence(&self) -> Option<&super::WriteFence> {
        None
    }

    /// Commits the final written bytes' digest into the host WAL.
    fn commit(self: Box<Self>, written_bytes: &[u8]) -> Result<(), String>;
    /// Safely aborts an unmutated prepared WAL entry after a disk write error.
    fn abort(self: Box<Self>, reason: &str) -> Result<(), String>;
}

/// Host hook invoked before a guarded tool mutates a path on disk, returning an
/// RAII [`PreparedWriteToken`] bound to that exact write call.
pub type GuardedWriteHook = Arc<
    dyn Fn(&Path) -> Result<Box<dyn PreparedWriteToken>, String> + Send + Sync,
>;

struct SplitWriteToken {
    path: PathBuf,
    post: Option<PostWriteCommitHook>,
}

impl PreparedWriteToken for SplitWriteToken {
    fn commit(self: Box<Self>, written_bytes: &[u8]) -> Result<(), String> {
        match self.post {
            Some(post) => post(&self.path, Ok(written_bytes)),
            None => Ok(()),
        }
    }

    fn abort(self: Box<Self>, reason: &str) -> Result<(), String> {
        match self.post {
            Some(post) => post(&self.path, Err(reason)),
            None => Ok(()),
        }
    }
}

/// Adapts a legacy `(PreWriteBackupHook, PostWriteCommitHook)` pair into a
/// single [`GuardedWriteHook`] while preserving zero-overhead `None` wiring.
#[must_use]
pub fn guarded_write_from_split_hooks(
    pre_write_backup: Option<PreWriteBackupHook>,
    post_write_commit: Option<PostWriteCommitHook>,
) -> Option<GuardedWriteHook> {
    if pre_write_backup.is_none() && post_write_commit.is_none() {
        return None;
    }
    Some(Arc::new(move |path: &Path| {
        if let Some(pre) = &pre_write_backup {
            pre(path)?;
        }
        Ok(Box::new(SplitWriteToken {
            path: path.to_path_buf(),
            post: post_write_commit.clone(),
        }))
    }))
}

#[must_use]
pub fn is_windows_reserved_device_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches([' ', '.']);
    // Split on both `.` and `:` so `CON:a` / `NUL:stream` cannot bypass
    // Win32 DOS device resolution (`RtlIsDosDeviceName_U`).
    let stem = trimmed
        .split(['.', ':'])
        .next()
        .unwrap_or(trimmed)
        .trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    )
}

#[must_use]
pub fn has_reserved_device_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::DeviceNS(_) => true,
            Prefix::Verbatim(name) => {
                name.to_str().is_none_or(is_windows_reserved_device_name)
            }
            _ => false,
        },
        Component::Normal(part) => part.to_str().is_none_or(|s| {
            is_windows_reserved_device_name(s)
                || (cfg!(windows) && s.contains(':'))
        }),
        _ => false,
    })
}

pub use flowy_core::fs::is_windows_reparse_point;

/// Resolve a tool path against the run's working directory.
#[must_use]
pub fn resolve_tool_path(run_ctx: &ToolRunContext, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(cwd) = &run_ctx.cwd {
        Path::new(cwd).join(path)
    } else {
        path.to_path_buf()
    }
}

/// Register every built-in tool on the registry without a pre-write backup hook.
pub fn register_builtin_tools(registry: &ToolRegistry) {
    register_builtin_tools_with_backup(registry, None);
}

/// Register every built-in tool, wiring an optional pre-write backup hook into
/// `write_file` and `edit_file`.
pub fn register_builtin_tools_with_backup(
    registry: &ToolRegistry,
    pre_write_backup: Option<PreWriteBackupHook>,
) {
    register_builtin_tools_with_hooks(registry, pre_write_backup, None);
}

/// Register every built-in tool, wiring optional pre-write backup and
/// post-write WAL commit hooks into `write_file` and `edit_file`.
pub fn register_builtin_tools_with_hooks(
    registry: &ToolRegistry,
    pre_write_backup: Option<PreWriteBackupHook>,
    post_write_commit: Option<PostWriteCommitHook>,
) {
    register_builtin_tools_with_guarded_write(
        registry,
        guarded_write_from_split_hooks(pre_write_backup, post_write_commit),
    );
}

/// Register every built-in tool, wiring an RAII [`GuardedWriteHook`] into
/// `write_file` and `edit_file`.
pub fn register_builtin_tools_with_guarded_write(
    registry: &ToolRegistry,
    guarded_write: Option<GuardedWriteHook>,
) {
    registry.register(read_file_tool());
    registry.register(write_file_tool(guarded_write.clone()));
    registry.register(edit_file_tool(guarded_write));
    registry.register(glob_tool());
    registry.register(grep_tool());
    registry.register(todo_write_tool());
}
