//! Remap absolute asset paths after importing a session from another machine.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::error::VimaxResult;

#[must_use]
pub fn looks_like_absolute_fs_path(raw: &str) -> bool {
    let text = raw.trim();
    if text.len() < 3 {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
    {
        return false;
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if text.starts_with("\\\\") {
        return true;
    }
    text.starts_with('/') && text.matches('/').count() >= 2
}

#[must_use]
pub fn remap_abs_path_to_root(
    stored: &str,
    new_root: &Path,
) -> Option<PathBuf> {
    let path = PathBuf::from(stored.trim());
    if path.as_os_str().is_empty() {
        return None;
    }
    if path.starts_with(new_root)
        && (flowy_core::fs::is_file(&path) || flowy_core::fs::is_dir(&path))
    {
        return None;
    }
    if flowy_core::fs::is_file(&path) || flowy_core::fs::is_dir(&path) {
        return None;
    }
    let parts: Vec<_> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_os_string()),
            _ => None,
        })
        .collect();
    if parts.len() < 2 {
        return None;
    }
    for width in (2..=parts.len()).rev() {
        let mut candidate = new_root.to_path_buf();
        for part in &parts[parts.len() - width..] {
            candidate.push(part);
        }
        if flowy_core::fs::is_file(&candidate)
            || flowy_core::fs::is_dir(&candidate)
        {
            return Some(candidate);
        }
    }
    None
}

pub fn remap_working_dir(working: &Path) -> VimaxResult<usize> {
    let mut changed = 0;
    remap_dir(working, working, &mut changed)?;
    Ok(changed)
}

fn remap_dir(dir: &Path, root: &Path, changed: &mut usize) -> VimaxResult<()> {
    if !flowy_core::fs::is_dir(dir) {
        return Ok(());
    }
    for entry in flowy_core::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if flowy_core::fs::is_dir(&path) {
            remap_dir(&path, root, changed)?;
            continue;
        }
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            *changed += rewrite_json_file(&path, root)?;
        }
    }
    Ok(())
}

fn rewrite_json_file(path: &Path, root: &Path) -> VimaxResult<usize> {
    let raw = flowy_core::fs::read_to_string(path)?;
    let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(0);
    };
    let changed = rewrite_value(&mut value, root);
    if changed == 0 {
        return Ok(0);
    }
    let pretty = serde_json::to_vec_pretty(&value)?;
    flowy_core::persistence::atomic_write(path, &pretty)?;
    Ok(changed)
}

fn rewrite_value(value: &mut Value, root: &Path) -> usize {
    match value {
        Value::String(text) => {
            if !looks_like_absolute_fs_path(text) {
                return 0;
            }
            if let Some(mapped) = remap_abs_path_to_root(text, root) {
                let next = mapped.to_string_lossy().into_owned();
                if next != *text {
                    *text = next;
                    return 1;
                }
            }
            0
        }
        Value::Array(items) => {
            items.iter_mut().map(|item| rewrite_value(item, root)).sum()
        }
        Value::Object(map) => {
            map.values_mut().map(|item| rewrite_value(item, root)).sum()
        }
        _ => 0,
    }
}
