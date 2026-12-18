//! Confined Office paths and historical writer tracking.
use std::path::{Path, PathBuf};
pub fn is_office_creator(name: &str) -> bool {
    matches!(name, "create_xlsx" | "create_docx" | "create_deck")
}

/// Text editors plus the Office generators. Verify and publish stay separate.
pub fn is_guarded_file_writer(name: &str) -> bool {
    matches!(name, "write_file" | "edit_file") || uses_output_root(name)
}

pub fn uses_output_root(name: &str) -> bool {
    is_office_creator(name) || name == "edit_xlsx"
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
    if Path::new(raw).is_absolute() {
        if crate::handle::host_local_write_allowed(raw) {
            return Ok(resolved);
        }
        return Err(format!("path escapes the working directory: {raw}"));
    }
    if !crate::handle::confined_to(confinement_root, &resolved_str) {
        return Err(format!("path escapes the working directory: {raw}"));
    }
    if let Some(out_root) = output_root
        && !crate::handle::confined_to(out_root, &resolved_str)
    {
        return Err(format!("path escapes the turn output directory: {raw}"));
    }
    Ok(resolved)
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

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("flowy-office-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }
}
