//! Workspace path confinement, ancestor canonicalization, and read-only attachment whitelisting.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::{
    AttachmentReference, ContextReference, PromptSubmission,
    types::ToolCallArgs,
};
use flowy_skills::{InstalledSkill, SkillId};

use super::{has_reserved_device_component, is_windows_reparse_point};
use crate::handle::lock;

/// Validated read-only file whitelist for outside-workspace attachments
/// (including `composer_staged/` files) authorized for one Worker turn.
#[derive(Clone, Debug, Default)]
pub(in crate::handle) struct AuthorizedReadAttachments {
    canonical_keys: HashSet<String>,
}

fn normalize_safe_file_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

impl AuthorizedReadAttachments {
    pub(in crate::handle) fn from_submission(
        data_root: &Path,
        owner_session_id: &str,
        submission: Option<&PromptSubmission>,
    ) -> Self {
        let Some(submission) = submission else {
            return Self::default();
        };
        Self::from_parts(
            data_root,
            owner_session_id,
            &submission.attachments,
            &submission.references,
        )
    }

    fn from_parts(
        data_root: &Path,
        owner_session_id: &str,
        attachments: &[AttachmentReference],
        references: &[ContextReference],
    ) -> Self {
        let mut canonical_keys = HashSet::new();
        let mut admit = |path: &Path, require_staged: bool| {
            let Some(raw) = path.to_str() else {
                return;
            };
            let Some(safe) = crate::local_path::resolve_safe_local_file(raw)
            else {
                tracing::warn!(
                    target: "flowy.sandbox",
                    path = %path.display(),
                    staged = require_staged,
                    "rejected unsafe or non-regular attachment path from worker whitelist"
                );
                return;
            };
            if require_staged {
                if !crate::session_attachments::is_authorized_managed_attachment(
                    data_root,
                    owner_session_id,
                    &safe,
                ) {
                    tracing::warn!(
                        target: "flowy.sandbox",
                        path = %path.display(),
                        resolved = %safe.display(),
                        owner = %owner_session_id,
                        "rejected staged attachment escaping composer_staged or owner session_attachments"
                    );
                    return;
                }
            } else if crate::session_attachments::is_under_managed_attachment_dir(
                data_root, &safe,
            ) {
                tracing::warn!(
                    target: "flowy.sandbox",
                    path = %path.display(),
                    resolved = %safe.display(),
                    owner = %owner_session_id,
                    "rejected non-staged attachment targeting managed attachment storage"
                );
                return;
            }
            canonical_keys.insert(normalize_safe_file_key(&safe));
        };
        for attachment in attachments {
            admit(&attachment.path, attachment.staged);
        }
        for reference in references {
            if let ContextReference::PastedSnippet {
                staged_path: Some(path),
                ..
            } = reference
            {
                admit(path, true);
            }
        }
        Self { canonical_keys }
    }

    pub(in crate::handle) fn permits(&self, root: &Path, raw: &str) -> bool {
        if self.canonical_keys.is_empty() {
            return false;
        }
        let candidate = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            root.join(raw)
        };
        let Some(candidate_str) = candidate.to_str() else {
            return false;
        };
        let Some(safe) =
            crate::local_path::resolve_safe_local_file(candidate_str)
        else {
            return false;
        };
        self.canonical_keys
            .contains(&normalize_safe_file_key(&safe))
    }
}

/// Host policy for file tools. The platform shell is handled by dedicated
/// guards because it executes commands rather than host file paths.
///
/// `read_file` may open an absolute local regular file outside the task
/// workspace. Writes, globs, and greps stay inside the workspace or an
/// installed skill root. UNC, device, and symlink paths stay refused.
pub(in crate::handle) fn path_guard(
    root: &Path,
    skills: &[InstalledSkill],
    active: &Arc<Mutex<HashSet<SkillId>>>,
    authorized_attachments: &AuthorizedReadAttachments,
    args: &ToolCallArgs,
) -> Option<String> {
    let key = match args.name.as_str() {
        "read_file" | "write_file" | "edit_file" | "glob" | "grep"
        | "create_deck" | "create_docx" | "create_xlsx" | "verify_deck"
        | "verify_artifact" => "path",
        _ => return None,
    };
    let raw = args.arguments.get(key).and_then(|value| value.as_str())?;
    if raw.trim().is_empty() {
        return None;
    }
    if crate::local_path::has_unc_or_device_prefix(raw) {
        return Some(format!("path escapes the working directory: {raw}"));
    }
    if confined_to(root, raw) {
        return None;
    }
    let writable =
        crate::office_write::is_guarded_file_writer(args.name.as_str());
    if writable {
        return Some(format!("path escapes the working directory: {raw}"));
    }
    if matches!(args.name.as_str(), "read_file" | "grep")
        && authorized_attachments.permits(root, raw)
    {
        return None;
    }
    let path = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let Some(skill) = skills
        .iter()
        .find(|skill| confined_to(&skill.root, &path.to_string_lossy()))
    else {
        if args.name == "read_file" && host_file_read_allowed(raw) {
            return None;
        }
        return Some(format!("path escapes the working directory: {raw}"));
    };
    if matches!(args.name.as_str(), "read_file" | "grep") {
        lock(active).insert(skill.id.clone());
    }
    None
}

/// An absolute local regular file outside any private `composer_staged` or
/// `session_attachments` directory, after UNC, device, and symlink checks.
fn host_file_read_allowed(raw: &str) -> bool {
    if is_under_managed_attachment_dir(Path::new(raw)) {
        return false;
    }
    let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
        return false;
    };
    !is_under_managed_attachment_dir(&safe)
}

fn is_under_managed_attachment_dir(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            std::path::Component::Normal(name)
                if crate::session_attachments::is_managed_attachment_dir_component(name)
        )
    })
}

pub fn confined_to(root: &Path, raw: &str) -> bool {
    if raw.trim().is_empty()
        || raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(raw)
    {
        return false;
    }
    let path = Path::new(raw);
    if has_reserved_device_component(path) {
        return false;
    }
    // Reject Windows drive-relative (`C:foo`) or rooted-without-drive (`\foo`)
    // paths on Windows, and walk component-by-component canonicalizing existing
    // symlinks/junctions BEFORE folding `..` so `link/../outside` can never
    // lexically collapse inside `root` while the OS follows `link` outside.
    let resolved_root = resolve_deepest_ancestor(root);
    let mut current = if path.is_absolute() {
        PathBuf::new()
    } else {
        let has_prefix_or_root = path.components().any(|c| {
            matches!(
                c,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )
        });
        if has_prefix_or_root {
            return false;
        }
        resolved_root.clone()
    };
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !current.pop() {
                    return false;
                }
                if let Ok(canon) = flowy_core::fs::canonicalize(&current) {
                    current = canon;
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if let Ok(meta) = flowy_core::fs::symlink_metadata(&current) {
                    if let Ok(canon) = flowy_core::fs::canonicalize(&current) {
                        current = canon;
                    } else if meta.file_type().is_symlink()
                        || is_windows_reparse_point(&meta)
                    {
                        // Dangling symlink or NTFS junction: fail closed
                        // rather than trusting a lexical target.
                        return false;
                    }
                }
            }
        }
    }
    let candidate = resolve_deepest_ancestor(&current);
    within(&resolved_root, &candidate)
}

pub(in crate::handle) fn resolve_deepest_ancestor(path: &Path) -> PathBuf {
    if let Ok(canonical) = flowy_core::fs::canonicalize(path) {
        return canonical;
    }
    // Walk top-down component by component, canonicalizing every existing prefix
    // BEFORE folding `.` / `..`. Once a non-existent segment begins
    // (`missing_depth > 0`), track suffix depth explicitly so trailing or
    // intermediate `..` never abort ancestor canonicalization (unlike
    // `Path::file_name()`, which returns `None` when ending in `..`) and still
    // re-enable canonicalization if `..` climbs back to the existing ancestor.
    let mut current = PathBuf::new();
    let mut missing_depth: usize = 0;
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
                if missing_depth == 0
                    && let Ok(canon) = flowy_core::fs::canonicalize(&current)
                {
                    current = canon;
                }
            }
            std::path::Component::CurDir => {
                if current.as_os_str().is_empty()
                    && missing_depth == 0
                    && let Ok(canon) = flowy_core::fs::canonicalize(".")
                {
                    current = canon;
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if missing_depth == 0 {
                    if let Ok(canon) = flowy_core::fs::canonicalize(&current) {
                        current = canon;
                    } else {
                        missing_depth = 1;
                    }
                } else {
                    missing_depth += 1;
                }
            }
            std::path::Component::ParentDir => {
                if missing_depth > 0 {
                    current.pop();
                    missing_depth -= 1;
                } else if matches!(
                    current.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    current.pop();
                    if let Ok(canon) = flowy_core::fs::canonicalize(&current) {
                        current = canon;
                    }
                } else if !matches!(
                    current.components().next_back(),
                    Some(
                        std::path::Component::Prefix(_)
                            | std::path::Component::RootDir
                    )
                ) {
                    current.push(component.as_os_str());
                }
            }
        }
    }
    if current.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        current
    }
}

pub(super) fn within(root: &Path, candidate: &Path) -> bool {
    crate::local_path::is_within_local_dir(root, candidate)
}

/// Fail-closed write-scope enforcement for turns holding a fine-grained
/// [`crate::handle::workspace_lock::WorkspaceLockScope::TargetFiles`] lease.
///
/// Blocks `write_file`, `edit_file`, and the Office creators targeting any file
/// outside `allowed_targets` (including missing/empty `path`), and enforces a
/// fail-closed read-only fence on `powershell`/`bash` so concurrent Workers in
/// the same bound workspace cannot bypass file locks via shell mutations.
pub(in crate::handle) fn check_target_files_write_scope(
    root: &Path,
    allowed_targets: &BTreeSet<String>,
    tool_name: &str,
    args: &serde_json::Value,
) -> Option<String> {
    let declared_list = || {
        allowed_targets
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    if matches!(tool_name, "powershell" | "bash") {
        let Some(command) = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Some(format!(
                "WRITE_SCOPE_RESTRICTED: `{tool_name}` requires a non-empty read-only command under scoped write targets [{}]; write ONLY via `write_file`, `edit_file`, `create_deck`, `create_docx`, or `create_xlsx`",
                declared_list()
            ));
        };
        if super::readonly_shell_fence::is_verified_readonly_shell_command(
            command,
            tool_name == "powershell",
        ) {
            return None;
        }
        return Some(format!(
            "WRITE_SCOPE_RESTRICTED: this task holds a scoped file write lease restricted to declared targets [{}]; shell mutations, redirections, and script interpreters are forbidden under scoped locking — use read-only inspection or write ONLY via `write_file`/`edit_file`/`create_deck`/`create_docx`/`create_xlsx` on declared targets",
            declared_list()
        ));
    }
    if !crate::office_write::is_guarded_file_writer(tool_name) {
        return None;
    }
    let Some(raw) = args
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Some(format!(
            "WRITE_SCOPE_RESTRICTED: `{tool_name}` requires an explicit `path` within declared write targets [{}]",
            declared_list()
        ));
    };
    if !confined_to(root, raw) {
        return Some(format!(
            "WRITE_SCOPE_RESTRICTED: path `{raw}` is outside the workspace or unsafe; declared write targets: [{}]",
            declared_list()
        ));
    }
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let resolved = resolve_deepest_ancestor(&joined);
    let rel = crate::handle::work::relative_to_workspace(root, &resolved);
    let key = rel
        .as_deref()
        .and_then(|p| p.to_str())
        .and_then(crate::handle::workspace_lock::normalize_target_file_key);
    if key.as_deref().is_some_and(|k| allowed_targets.contains(k)) {
        return None;
    }
    Some(format!(
        "WRITE_SCOPE_RESTRICTED: this task holds a scoped file write lease restricted to declared targets [{}]; writing `{raw}` is forbidden to prevent concurrent workspace races",
        declared_list()
    ))
}
