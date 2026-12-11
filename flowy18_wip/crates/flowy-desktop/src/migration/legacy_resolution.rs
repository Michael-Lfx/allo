//! Path comparison, bounded NTFS junction validation, and pinned resolution of the legacy store root.

use flowy_core::fs;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

use super::invalid;
use super::win32_reparse::{
    ReparseKind, canonical_handle_path, ensure_local_disk_path,
    ensure_local_volume, inspect_handle, open_reparse_probe,
    plain_directory_exists, read_pinned_junction, reparse_error,
    strip_verbatim_prefix,
};

pub(super) const MAX_JUNCTION_HOPS: usize = 16;

fn normalize_path_for_comparison(path: &Path) -> PathBuf {
    let resolved = path
        .ancestors()
        .find_map(|ancestor| {
            let canonical = fs::canonicalize(ancestor).ok()?;
            let suffix = path.strip_prefix(ancestor).ok()?;
            Some(canonical.join(suffix))
        })
        .unwrap_or_else(|| path.to_path_buf());
    strip_verbatim_prefix(&resolved)
}

fn comparable_components(path: &Path) -> Option<Vec<String>> {
    let normalized = strip_verbatim_prefix(path);
    let mut parts = Vec::new();
    for component in normalized.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Prefix(prefix) => {
                parts.push(prefix.as_os_str().to_string_lossy().to_lowercase());
            }
            Component::RootDir => {
                parts.push(String::from("\\"));
            }
            Component::Normal(name) => {
                parts.push(name.to_string_lossy().to_lowercase());
            }
        }
    }
    (!parts.is_empty()).then_some(parts)
}

fn same_normalized_path(first: &Path, second: &Path) -> bool {
    let (Some(first), Some(second)) =
        (comparable_components(first), comparable_components(second))
    else {
        return false;
    };
    first == second
}

fn paths_overlap(first: &Path, second: &Path) -> bool {
    let (Some(first), Some(second)) =
        (comparable_components(first), comparable_components(second))
    else {
        return true;
    };
    first.iter().zip(second.iter()).all(|(a, b)| a == b)
}

fn is_strict_ancestor(ancestor: &Path, descendant: &Path) -> bool {
    let (Some(ancestor), Some(descendant)) = (
        comparable_components(ancestor),
        comparable_components(descendant),
    ) else {
        return true;
    };
    ancestor.len() < descendant.len()
        && ancestor.iter().zip(descendant.iter()).all(|(a, b)| a == b)
}

fn push_unique_alias(aliases: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !aliases
        .iter()
        .any(|existing| same_normalized_path(existing, &candidate))
    {
        aliases.push(candidate);
    }
}

const fn has_disk_drive_root(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

pub(super) fn validate_junction_target(raw: &Path) -> io::Result<PathBuf> {
    let text = raw
        .to_str()
        .ok_or_else(|| invalid("junction target path is not valid UTF-8"))?;
    if text.is_empty()
        || text.contains('\0')
        || text.contains("://")
        || text.starts_with("//")
    {
        return Err(invalid(format!(
            "unsupported junction target: {}",
            raw.display()
        )));
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with(r"\??\unc\")
        || lower.starts_with(r"\\?\unc\")
        || lower.starts_with(r"\\.\")
    {
        return Err(invalid(format!(
            "unsupported junction target: {}",
            raw.display()
        )));
    }
    let normalized = if let Some(rest) = text
        .strip_prefix(r"\??\")
        .map(|rest| {
            let global = r"Global\";
            if rest
                .get(..global.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(global))
            {
                &rest[global.len()..]
            } else {
                rest
            }
        })
        .or_else(|| text.strip_prefix(r"\\?\"))
    {
        if !has_disk_drive_root(rest) {
            return Err(invalid(format!(
                "unsupported junction target: {}",
                raw.display()
            )));
        }
        PathBuf::from(rest)
    } else if text.starts_with(r"\\") || !has_disk_drive_root(text) {
        return Err(invalid(format!(
            "unsupported junction target: {}",
            raw.display()
        )));
    } else {
        PathBuf::from(text)
    };
    if flowy_agent::has_reserved_device_component(&normalized) {
        return Err(invalid(format!(
            "junction target contains reserved device name: {}",
            raw.display()
        )));
    }
    let mut components = normalized.components();
    match components.next() {
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_)) => {}
        _ => {
            return Err(invalid(format!(
                "unsupported junction target: {}",
                raw.display()
            )));
        }
    }
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(invalid(format!(
            "unsupported junction target: {}",
            raw.display()
        )));
    }
    for component in components {
        if !matches!(component, Component::Normal(_)) {
            return Err(invalid(format!(
                "junction target contains traversal components: {}",
                raw.display()
            )));
        }
    }
    Ok(normalized)
}

struct JunctionWalkState {
    pinned: Vec<File>,
    hops: usize,
    visited: Vec<PathBuf>,
    parent_norm: PathBuf,
    target_norm: PathBuf,
}

impl JunctionWalkState {
    fn resolve_junction(
        &mut self,
        junction_path: &Path,
        junction: &File,
    ) -> io::Result<PathBuf> {
        self.hops += 1;
        if self.hops > MAX_JUNCTION_HOPS {
            return Err(invalid(
                "too many junction redirects while resolving legacy data",
            ));
        }
        let visit_key = junction_path.to_path_buf();
        if self
            .visited
            .iter()
            .any(|seen| same_normalized_path(seen, &visit_key))
        {
            return Err(invalid(
                "junction cycle detected while resolving legacy data",
            ));
        }
        self.visited.push(visit_key);

        let raw_target = read_pinned_junction(junction)?;
        let local_target = validate_junction_target(&raw_target)?;
        let mut current = PathBuf::new();
        let mut resolved_by_junction = false;
        for component in local_target.components() {
            match component {
                Component::Prefix(prefix) => {
                    current.push(prefix.as_os_str());
                }
                Component::RootDir => {
                    current.push(Component::RootDir.as_os_str());
                    ensure_local_volume(&current)?;
                    let handle = open_reparse_probe(&current, false)?
                        .ok_or_else(|| {
                            invalid(format!(
                                "junction target root does not exist: {}",
                                current.display()
                            ))
                        })?;
                    let (is_dir, kind) = inspect_handle(&handle)?;
                    if kind != ReparseKind::None {
                        return Err(reparse_error(&current));
                    }
                    if !is_dir {
                        return Err(invalid(format!(
                            "expected a directory at {}",
                            current.display()
                        )));
                    }
                    self.pinned.push(handle);
                }
                Component::Normal(part) => {
                    current.push(part);
                    let handle = open_reparse_probe(&current, false)?
                        .ok_or_else(|| {
                            invalid(format!(
                                "junction target does not exist: {}",
                                current.display()
                            ))
                        })?;
                    let (is_dir, kind) = inspect_handle(&handle)?;
                    if kind == ReparseKind::Disallowed {
                        return Err(reparse_error(&current));
                    }
                    if !is_dir {
                        return Err(invalid(format!(
                            "expected a directory at {}",
                            current.display()
                        )));
                    }
                    resolved_by_junction = kind == ReparseKind::MountPoint;
                    if resolved_by_junction {
                        current = self.resolve_junction(&current, &handle)?;
                    }
                    self.pinned.push(handle);
                }
                Component::CurDir | Component::ParentDir => {
                    return Err(invalid(format!(
                        "junction target contains traversal components: {}",
                        raw_target.display()
                    )));
                }
            }
        }

        let canonical =
            if resolved_by_junction {
                current
            } else {
                canonical_handle_path(self.pinned.last().ok_or_else(|| {
                    invalid("missing pinned junction target")
                })?)?
            };
        ensure_local_disk_path(&canonical)?;
        self.visited.pop();
        if paths_overlap(&canonical, &self.parent_norm)
            || paths_overlap(&canonical, &self.target_norm)
        {
            return Err(invalid(format!(
                "legacy junction target {} overlaps FlowyStudio data directory",
                canonical.display()
            )));
        }
        Ok(canonical)
    }
}

pub(super) struct ResolvedLegacy {
    pub(super) real_path: PathBuf,
    pub(super) aliases: Vec<PathBuf>,
    _pinned: Vec<File>,
}

pub(super) fn resolve_legacy(
    base: &Path,
    legacy: &Path,
    parent: &Path,
    target: &Path,
) -> io::Result<Option<ResolvedLegacy>> {
    let relative = legacy.strip_prefix(base).map_err(invalid)?;
    let components: Vec<&std::ffi::OsStr> = relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(invalid("invalid legacy data path")),
        })
        .collect::<io::Result<_>>()?;
    if components.is_empty() {
        return Err(invalid("invalid legacy data path"));
    }

    let mut walk = JunctionWalkState {
        pinned: Vec::new(),
        hops: 0,
        visited: Vec::new(),
        parent_norm: normalize_path_for_comparison(parent),
        target_norm: normalize_path_for_comparison(target),
    };
    let mut aliases = vec![legacy.to_path_buf()];
    let mut normalized_aliases = Vec::new();
    let mut current = base.to_path_buf();
    let mut resolved_by_junction = false;

    for (index, part) in components.iter().enumerate() {
        current.push(part);
        let Some(handle) = open_reparse_probe(&current, false)? else {
            return Ok(None);
        };
        let (is_dir, kind) = inspect_handle(&handle)?;
        if kind == ReparseKind::Disallowed {
            return Err(reparse_error(&current));
        }
        if !is_dir {
            return Err(invalid(format!(
                "expected a directory at {}",
                current.display()
            )));
        }
        resolved_by_junction = kind == ReparseKind::MountPoint;
        if resolved_by_junction {
            current = walk.resolve_junction(&current, &handle)?;
            let mut alias = current.clone();
            for remaining in &components[index + 1..] {
                alias.push(remaining);
            }
            push_unique_alias(&mut aliases, alias.clone());
            push_unique_alias(&mut normalized_aliases, alias);
        }
        walk.pinned.push(handle);
    }

    let canonical =
        if resolved_by_junction {
            current
        } else {
            canonical_handle_path(walk.pinned.last().ok_or_else(|| {
                invalid("missing pinned legacy data directory")
            })?)?
        };
    if walk.hops != 0 {
        ensure_local_disk_path(&canonical)?;
    }
    if !plain_directory_exists(&canonical)? {
        return Err(invalid(format!(
            "expected a directory at {}",
            canonical.display()
        )));
    }
    if paths_overlap(&canonical, &walk.parent_norm)
        || paths_overlap(&canonical, &walk.target_norm)
    {
        return Err(invalid(format!(
            "legacy data directory {} overlaps FlowyStudio data directory",
            canonical.display()
        )));
    }
    let canonical_base = strip_verbatim_prefix(&fs::canonicalize(base)?);
    let logical_norm = canonical_base.join(relative);
    push_unique_alias(&mut normalized_aliases, logical_norm.clone());
    if normalized_aliases
        .iter()
        .any(|alias| is_strict_ancestor(&canonical, alias))
    {
        return Err(invalid(format!(
            "legacy data directory {} is an ancestor of {}",
            canonical.display(),
            legacy.display()
        )));
    }
    push_unique_alias(&mut aliases, logical_norm);
    push_unique_alias(&mut aliases, canonical.clone());
    Ok(Some(ResolvedLegacy {
        real_path: canonical,
        aliases,
        _pinned: walk.pinned,
    }))
}
