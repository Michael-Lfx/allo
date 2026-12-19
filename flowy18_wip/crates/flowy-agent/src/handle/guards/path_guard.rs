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
    pub(in crate::handle) write_permit: Arc<Mutex<Option<String>>>,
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
        Self {
            canonical_keys,
            ..Default::default()
        }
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

    #[must_use]
    pub(in crate::handle) fn permits_safe_file(&self, safe: &Path) -> bool {
        !self.canonical_keys.is_empty()
            && self.canonical_keys.contains(&normalize_safe_file_key(safe))
    }

    /// Pure lexical pre-authorization: no filesystem access, canonicalization,
    /// or symlink probing. Used before any path is handed to the resolver.
    #[must_use]
    pub(in crate::handle) fn permits_normalized_path(
        &self,
        candidate: &Path,
    ) -> bool {
        !self.canonical_keys.is_empty()
            && self.canonical_keys.contains(&normalize_safe_file_key(
                &crate::local_path::strip_verbatim_prefix(candidate),
            ))
    }
}

/// Host policy for file tools. The platform shell is handled by dedicated
/// guards because it executes commands rather than host file paths.
///
/// `read_file` and ordinary writers may use an absolute local file outside
/// the session workspace. Relative traversal, globs, and greps stay inside
/// the workspace or an installed skill root. UNC, device, and symlink paths
/// stay refused.
pub(in crate::handle) fn path_guard(
    root: &Path,
    skills: &[InstalledSkill],
    active: &Arc<Mutex<HashSet<SkillId>>>,
    authorized_attachments: &AuthorizedReadAttachments,
    args: &ToolCallArgs,
) -> Option<String> {
    let key = match args.name.as_str() {
        "read_file" | "write_file" | "edit_file" | "glob" | "grep" => "path",
        name if crate::office::tracked_writer(name).is_some()
            || crate::office::lookup(name)
                .is_some_and(|s| s.kind != crate::office::Kind::Publish) =>
        {
            "path"
        }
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
        if !authorized_attachments.permits(root, raw)
            && host_local_write_allowed(raw)
            && lock(&authorized_attachments.write_permit).as_deref()
                == Some(raw)
        {
            return None;
        }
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

/// An absolute local file the user can already name, including one that does
/// not exist yet when its parent directory is a safe local folder.
/// Filesystem roots stay refused. The session workspace is not a boundary.
pub fn host_local_write_allowed(raw: &str) -> bool {
    let path = Path::new(raw);
    if !path.is_absolute() || is_under_managed_attachment_dir(path) {
        return false;
    }
    if host_file_read_allowed(raw) {
        return true;
    }
    let Some(parent) = crate::local_path::resolve_safe_parent_dir(raw) else {
        return false;
    };
    !is_filesystem_root(&parent) && !is_under_managed_attachment_dir(&parent)
}

fn is_filesystem_root(path: &Path) -> bool {
    !path
        .components()
        .any(|component| matches!(component, std::path::Component::Normal(_)))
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

/// Structured classification returned by [`classify_target_files_write_scope`].
pub(super) enum TargetFilesScopeCheck {
    Allowed,
    HardDeny(String),
    ExpandableWorkspaceFile {
        key: String,
        rel_path: String,
        reason: String,
    },
}

/// Lexical component equality aligned with platform path semantics.
fn component_eq(
    a: &std::path::Component<'_>,
    b: &std::path::Component<'_>,
) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

enum LexicalTailSeg {
    Parent,
    Normal(std::ffi::OsString),
}

/// Strips `prefix` from `candidate` component-wise (skipping `.`), returning
/// the remaining un-normalized tail segments when `candidate` lexically
/// starts with `prefix`.
fn strip_lexical_prefix(
    candidate: &Path,
    prefix: &Path,
) -> Option<Vec<LexicalTailSeg>> {
    let cand_comps: Vec<_> = candidate
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    let pref_comps: Vec<_> = prefix
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    if pref_comps.is_empty() || cand_comps.len() < pref_comps.len() {
        return None;
    }
    for (c, p) in cand_comps.iter().zip(pref_comps.iter()) {
        if !component_eq(c, p) {
            return None;
        }
    }
    let mut tail = Vec::with_capacity(cand_comps.len() - pref_comps.len());
    for comp in &cand_comps[pref_comps.len()..] {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                tail.push(LexicalTailSeg::Parent);
            }
            std::path::Component::Normal(seg) => {
                tail.push(LexicalTailSeg::Normal(seg.to_os_string()));
            }
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                return None;
            }
        }
    }
    Some(tail)
}

/// Inspects every lexical path segment under `root` BEFORE ancestor
/// canonicalization dereferences an in-workspace symlink or NTFS junction.
///
/// Returns `Ok(true)` when any traversed segment is a symlink or unsafe
/// reparse point (preserving `OneDrive` cloud placeholders via
/// `is_link_or_unsafe_reparse`), or when an absolute path reaches `root` only
/// via an external symlink alias. Propagates non-`NotFound` metadata errors
/// fail-closed.
pub(super) fn has_symlink_or_unsafe_reparse_under_root(
    root: &Path,
    raw: &str,
) -> Result<bool, String> {
    let path = Path::new(raw);
    let resolved_root = resolve_deepest_ancestor(root);
    let (mut cursor, tail): (PathBuf, Vec<LexicalTailSeg>) = if path
        .is_absolute()
    {
        let clean_cand = crate::local_path::strip_verbatim_prefix(path);
        let clean_root = crate::local_path::strip_verbatim_prefix(root);
        let clean_resolved =
            crate::local_path::strip_verbatim_prefix(&resolved_root);
        if let Some(rest) = strip_lexical_prefix(&clean_cand, &clean_root) {
            (clean_root, rest)
        } else if let Some(rest) =
            strip_lexical_prefix(&clean_cand, &clean_resolved)
        {
            (clean_resolved, rest)
        } else {
            return Ok(true);
        }
    } else {
        let mut rel_tail = Vec::new();
        for comp in path.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    rel_tail.push(LexicalTailSeg::Parent);
                }
                std::path::Component::Normal(seg) => {
                    rel_tail.push(LexicalTailSeg::Normal(seg.to_os_string()));
                }
                std::path::Component::Prefix(_)
                | std::path::Component::RootDir => {
                    return Ok(true);
                }
            }
        }
        (root.to_path_buf(), rel_tail)
    };
    for seg in tail {
        match seg {
            LexicalTailSeg::Parent => {
                if !cursor.pop() {
                    return Ok(true);
                }
            }
            LexicalTailSeg::Normal(name) => {
                cursor.push(&name);
                match flowy_core::fs::symlink_metadata(&cursor) {
                    Ok(meta) => {
                        if crate::local_path::is_link_or_unsafe_reparse(
                            &cursor, &meta,
                        ) {
                            return Ok(true);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(format!(
                            "could not inspect metadata for `{raw}`: {err}"
                        ));
                    }
                }
            }
        }
    }
    Ok(false)
}

/// Fail-closed write-scope classification for turns holding a fine-grained
/// [`crate::handle::workspace_lock::WorkspaceLockScope::TargetFiles`] lease.
///
/// Distinguishes hard denials (shell mutations, missing path, escapes/symlinks,
/// non-normalizable paths) from clean, confined workspace files outside
/// `allowed_targets` that may either be denied on concurrent contention or
/// routed to zero-lock `ScopeConfirmCard` expansion.
pub(super) fn classify_target_files_write_scope(
    root: &Path,
    allowed_targets: &BTreeSet<String>,
    tool_name: &str,
    args: &serde_json::Value,
) -> TargetFilesScopeCheck {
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
            return TargetFilesScopeCheck::HardDeny(format!(
                "WRITE_SCOPE_RESTRICTED: `{tool_name}` requires a non-empty read-only command under scoped write targets [{}]; write ONLY via `write_file` or `edit_file`",
                declared_list()
            ));
        };
        if super::readonly_shell_fence::is_verified_readonly_shell_command(
            command,
            tool_name == "powershell",
        ) {
            return TargetFilesScopeCheck::Allowed;
        }
        return TargetFilesScopeCheck::HardDeny(format!(
            "WRITE_SCOPE_RESTRICTED: this task holds a scoped file write lease restricted to declared targets [{}]; shell mutations, redirections, and script interpreters are forbidden under scoped locking — use read-only inspection or write ONLY via `write_file`/`edit_file` on declared targets",
            declared_list()
        ));
    }
    if !crate::office_write::is_guarded_file_writer(tool_name) {
        return TargetFilesScopeCheck::Allowed;
    }
    let Some(raw) = args
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TargetFilesScopeCheck::HardDeny(format!(
            "WRITE_SCOPE_RESTRICTED: `{tool_name}` requires an explicit `path` within declared write targets [{}]",
            declared_list()
        ));
    };
    if !confined_to(root, raw) {
        return TargetFilesScopeCheck::HardDeny(format!(
            "WRITE_SCOPE_RESTRICTED: path `{raw}` is outside the workspace or unsafe; declared write targets: [{}]",
            declared_list()
        ));
    }
    match has_symlink_or_unsafe_reparse_under_root(root, raw) {
        Ok(true) => {
            return TargetFilesScopeCheck::HardDeny(format!(
                "WRITE_SCOPE_RESTRICTED: refusing symlink or unsafe reparse point `{raw}`; declared write targets: [{}]",
                declared_list()
            ));
        }
        Err(err) => {
            return TargetFilesScopeCheck::HardDeny(format!(
                "WRITE_SCOPE_RESTRICTED: {err}"
            ));
        }
        Ok(false) => {}
    }
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let resolved = resolve_deepest_ancestor(&joined);
    if let Some(code) =
        crate::handle::work::reserved_flowy_write_denial(root, &resolved)
    {
        return TargetFilesScopeCheck::HardDeny(format!(
            "{code}: model tool `{tool_name}` cannot write inside .flowy/ host metadata or reports: {raw}"
        ));
    }
    let rel = crate::handle::work::relative_to_workspace(root, &resolved);
    let rel_str = rel
        .as_deref()
        .and_then(|p| p.to_str())
        .map(|s| s.replace('\\', "/"));
    let key = rel_str
        .as_deref()
        .and_then(crate::handle::workspace_lock::normalize_target_file_key);
    if key.as_deref().is_some_and(|k| allowed_targets.contains(k)) {
        return TargetFilesScopeCheck::Allowed;
    }
    let reason = format!(
        "WRITE_SCOPE_RESTRICTED: this task holds a scoped file write lease restricted to declared targets [{}]; writing `{raw}` is forbidden to prevent concurrent workspace races",
        declared_list()
    );
    match (key, rel_str) {
        (Some(key), Some(rel_path)) => {
            TargetFilesScopeCheck::ExpandableWorkspaceFile {
                key,
                rel_path,
                reason,
            }
        }
        _ => TargetFilesScopeCheck::HardDeny(reason),
    }
}

/// Fail-closed write-scope enforcement for turns holding a fine-grained
/// [`crate::handle::workspace_lock::WorkspaceLockScope::TargetFiles`] lease.
#[cfg(test)]
pub(in crate::handle) fn check_target_files_write_scope(
    root: &Path,
    allowed_targets: &BTreeSet<String>,
    tool_name: &str,
    args: &serde_json::Value,
) -> Option<String> {
    match classify_target_files_write_scope(
        root,
        allowed_targets,
        tool_name,
        args,
    ) {
        TargetFilesScopeCheck::Allowed => None,
        TargetFilesScopeCheck::HardDeny(reason)
        | TargetFilesScopeCheck::ExpandableWorkspaceFile { reason, .. } => {
            Some(reason)
        }
    }
}
