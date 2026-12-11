//! Skill-root path normalization, candidate resolution, and marker matching.

use std::path::{Path, PathBuf};

use flowy_skills::InstalledSkill;

use super::is_windows_reparse_point;
use super::path_guard::{resolve_deepest_ancestor, within};
use super::skill_shell_parser::env_percent_expansion_start;

pub(super) struct ResolvedSkillRoot<'a> {
    pub(super) skill: &'a InstalledSkill,
    pub(super) resolved_root: PathBuf,
    pub(super) resolved_scripts: PathBuf,
    pub(super) root_markers: Vec<String>,
}

impl<'a> ResolvedSkillRoot<'a> {
    pub(super) fn new(skill: &'a InstalledSkill) -> Self {
        let resolved_root = normalize_local_path(&skill.root);
        let resolved_scripts =
            normalize_local_path(&skill.root.join("scripts"));
        let mut root_markers = Vec::with_capacity(2);
        for candidate in [skill.root.as_path(), resolved_root.as_path()] {
            let marker = normalized_path_marker(candidate);
            if !marker.is_empty() && !root_markers.contains(&marker) {
                root_markers.push(marker);
            }
        }
        Self {
            skill,
            resolved_root,
            resolved_scripts,
            root_markers,
        }
    }
}

pub(super) enum ResolvedPathOutcome<'a> {
    Clean {
        final_path: PathBuf,
        touched_skill: Option<&'a ResolvedSkillRoot<'a>>,
    },
    UnresolvableSkill(&'a InstalledSkill),
    /// The shell can resolve this path to a place the guard cannot see.
    Unresolvable,
    Ignored,
}

pub(super) fn lexical_join(base: &Path, path: &Path) -> PathBuf {
    let mut components = path.components().peekable();
    let starts_with_prefix =
        matches!(components.peek(), Some(std::path::Component::Prefix(_)));
    let has_root_dir = path
        .components()
        .any(|component| matches!(component, std::path::Component::RootDir));
    let mut current = if starts_with_prefix || has_root_dir {
        PathBuf::new()
    } else {
        base.to_path_buf()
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
                if matches!(
                    current.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    current.pop();
                }
            }
            std::path::Component::Normal(part) => current.push(part),
        }
    }
    current
}

pub(super) fn resolve_candidate_path<'a>(
    path: &Path,
    resolved_cwd: &Path,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
    anchor_rooted_to_cwd_prefix: bool,
) -> ResolvedPathOutcome<'a> {
    let mut components = path.components().peekable();
    let starts_with_prefix =
        matches!(components.peek(), Some(std::path::Component::Prefix(_)));
    let has_root_dir = path
        .components()
        .any(|component| matches!(component, std::path::Component::RootDir));

    // PowerShell drive-qualified relative form (`C:foo`, `C:..\skills`). The
    // shell resolves it from the process's current directory on that drive,
    // which this guard cannot know. Fail closed instead of ignoring it.
    if starts_with_prefix && !has_root_dir {
        if let Some(skill) =
            find_marker_skill(&path.to_string_lossy(), resolved_skills)
        {
            return ResolvedPathOutcome::UnresolvableSkill(skill);
        }
        return ResolvedPathOutcome::Unresolvable;
    }

    let mut current = if starts_with_prefix {
        PathBuf::new()
    } else if has_root_dir {
        if anchor_rooted_to_cwd_prefix {
            match resolved_cwd.components().next() {
                Some(std::path::Component::Prefix(prefix)) => {
                    PathBuf::from(prefix.as_os_str())
                }
                _ => PathBuf::new(),
            }
        } else {
            PathBuf::new()
        }
    } else {
        resolved_cwd.to_path_buf()
    };

    let mut missing_depth: usize = 0;
    let mut touched_skill = matching_skill(&current, resolved_skills);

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
                    current = crate::local_path::strip_verbatim_prefix(&canon);
                }
            }
            std::path::Component::CurDir => {}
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
                        current =
                            crate::local_path::strip_verbatim_prefix(&canon);
                    }
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if missing_depth == 0 {
                    match flowy_core::fs::symlink_metadata(&current) {
                        Ok(meta) => {
                            if let Ok(canon) =
                                flowy_core::fs::canonicalize(&current)
                            {
                                current =
                                    crate::local_path::strip_verbatim_prefix(
                                        &canon,
                                    );
                            } else if meta.file_type().is_symlink()
                                || is_windows_reparse_point(&meta)
                            {
                                if let Some(entry) =
                                    touched_skill.or_else(|| {
                                        matching_skill(
                                            &current,
                                            resolved_skills,
                                        )
                                    })
                                {
                                    return ResolvedPathOutcome::UnresolvableSkill(
                                        entry.skill,
                                    );
                                }
                                return ResolvedPathOutcome::Ignored;
                            } else {
                                missing_depth = 1;
                            }
                        }
                        Err(_) => {
                            missing_depth = 1;
                        }
                    }
                } else {
                    missing_depth += 1;
                }
            }
        }
        if touched_skill.is_none() {
            touched_skill = matching_skill(&current, resolved_skills);
        }
    }

    ResolvedPathOutcome::Clean {
        final_path: current,
        touched_skill,
    }
}

pub(super) fn find_suspicious_skill_reference<'a>(
    raw: &str,
    bases: &[PathBuf],
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a InstalledSkill> {
    if let Some(skill) = find_marker_skill(raw, resolved_skills) {
        return Some(skill);
    }
    let prefix = static_prefix_before_expansion(raw);
    if prefix.is_empty() {
        return None;
    }
    let path = Path::new(prefix);
    bases.iter().find_map(|base| {
        match resolve_candidate_path(path, base, resolved_skills, false) {
            ResolvedPathOutcome::UnresolvableSkill(skill) => Some(skill),
            ResolvedPathOutcome::Clean {
                final_path,
                touched_skill,
            } => matching_skill(&final_path, resolved_skills)
                .or(touched_skill)
                .map(|entry| entry.skill),
            ResolvedPathOutcome::Unresolvable
            | ResolvedPathOutcome::Ignored => None,
        }
    })
}

fn find_marker_skill<'a>(
    raw: &str,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a InstalledSkill> {
    let normalized = normalize_marker_text(raw);
    resolved_skills
        .iter()
        .find(|entry| {
            entry
                .root_markers
                .iter()
                .any(|marker| contains_path_marker(&normalized, marker))
        })
        .map(|entry| entry.skill)
}

pub(super) fn matching_skill<'a>(
    candidate: &Path,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a ResolvedSkillRoot<'a>> {
    resolved_skills
        .iter()
        .filter(|entry| within(&entry.resolved_root, candidate))
        .max_by_key(|entry| entry.resolved_root.as_os_str().len())
}

pub(super) fn normalize_local_path(path: &Path) -> PathBuf {
    crate::local_path::strip_verbatim_prefix(&resolve_deepest_ancestor(path))
}

fn normalized_path_marker(path: &Path) -> String {
    normalize_marker_text(&path.to_string_lossy())
        .trim_end_matches('/')
        .to_owned()
}

fn normalize_marker_text(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    #[cfg(windows)]
    {
        slash.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        slash
    }
}

fn contains_path_marker(haystack: &str, marker: &str) -> bool {
    if marker.is_empty() {
        return false;
    }
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(marker) {
        let start = offset + pos;
        let end = start + marker.len();
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_');
        let after_ok = haystack[end..].chars().next().is_none_or(|ch| {
            matches!(
                ch,
                '/' | ' '
                    | '\t'
                    | '\n'
                    | '\r'
                    | '"'
                    | '\''
                    | ';'
                    | '|'
                    | '&'
                    | ')'
                    | ','
                    | '$'
                    | '*'
                    | '?'
                    | '%'
                    | '{'
                    | '['
            )
        });
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
        while !haystack.is_char_boundary(offset) {
            offset += 1;
        }
    }
    false
}

fn static_prefix_before_expansion(raw: &str) -> &str {
    let cut = raw
        .find(['$', '*', '?', '`', '{', '['])
        .into_iter()
        .chain(env_percent_expansion_start(raw))
        .min();
    let prefix = cut.map_or(raw, |idx| &raw[..idx]);
    prefix.trim_end_matches(['/', '\\'])
}

pub(super) fn strip_file_uri_prefix(raw: &str) -> &str {
    let Some(prefix) = raw.get(..7) else {
        return raw;
    };
    if !prefix.eq_ignore_ascii_case("file://") {
        return raw;
    }
    let rest = &raw[7..];
    #[cfg(windows)]
    {
        if let Some(after_slash) = rest.strip_prefix('/') {
            let bytes = after_slash.as_bytes();
            if bytes.len() >= 2
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
            {
                return after_slash;
            }
        }
    }
    rest
}

#[cfg(windows)]
pub(super) fn is_rooted_without_prefix(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::RootDir)
    )
}

#[cfg(windows)]
pub(super) fn has_disk_prefix(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(_))
    )
}

pub(super) fn same_local_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        let left = left
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        let right = right
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        left == right
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

pub(super) fn is_strictly_within(root: &Path, candidate: &Path) -> bool {
    within(root, candidate) && !same_local_path(root, candidate)
}
