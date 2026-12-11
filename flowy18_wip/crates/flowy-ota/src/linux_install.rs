use crate::error::UpdateError;
use flowy_core::fs;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Replace the running `AppImage` with the verified package and return its path.
///
/// The caller is responsible for spawning the detached post-exit relauncher and
/// shutting down gracefully on the main thread so `instance.lock` is released
/// before the new `AppImage` starts.
pub fn replace_appimage(package: &Path) -> Result<PathBuf, UpdateError> {
    let target = current_appimage()?;
    let parent = target.parent().ok_or_else(|| {
        UpdateError::Install("AppImage has no parent directory".into())
    })?;
    let (staging, mut staging_file) = create_exclusive_staging(parent)?;

    let mut source = fs::open(package).map_err(|error| {
        let _ = fs::remove_file(&staging);
        UpdateError::Install(error.to_string())
    })?;
    if let Err(error) = io::copy(&mut source, &mut staging_file) {
        drop(staging_file);
        let _ = fs::remove_file(&staging);
        return Err(UpdateError::Install(error.to_string()));
    }
    if let Err(error) = staging_file.sync_all() {
        drop(staging_file);
        let _ = fs::remove_file(&staging);
        return Err(UpdateError::Install(error.to_string()));
    }
    let mut permissions = staging_file
        .metadata()
        .map_err(|error| {
            let _ = fs::remove_file(&staging);
            UpdateError::Install(error.to_string())
        })?
        .permissions();
    permissions.set_mode(0o755);
    if let Err(error) = staging_file.set_permissions(permissions) {
        drop(staging_file);
        let _ = fs::remove_file(&staging);
        return Err(UpdateError::Install(error.to_string()));
    }
    drop(staging_file);

    let backup = target.with_extension("AppImage.bak");
    let _ = fs::remove_file(&backup);
    if let Err(error) = fs::rename(&target, &backup) {
        let _ = fs::remove_file(&staging);
        return Err(UpdateError::Install(error.to_string()));
    }
    if let Err(error) = fs::rename(&staging, &target) {
        let _ = fs::rename(&backup, &target);
        let _ = fs::remove_file(&staging);
        return Err(UpdateError::Install(error.to_string()));
    }
    let _ = fs::remove_file(&backup);

    Ok(target)
}

fn create_exclusive_staging(
    parent: &Path,
) -> Result<(PathBuf, File), UpdateError> {
    let pid = std::process::id();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for attempt in 0u32..32 {
        let candidate =
            parent.join(format!(".flowy-ota-{pid}-{stamp}-{attempt}.AppImage"));
        match fs::open_with(
            &candidate,
            OpenOptions::new().write(true).create_new(true),
        ) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(UpdateError::Install(error.to_string())),
        }
    }
    Err(UpdateError::Install(
        "could not allocate exclusive AppImage staging file".into(),
    ))
}

fn is_safe_regular_appimage(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let Ok(parent_meta) = fs::symlink_metadata(parent) else {
            return false;
        };
        if parent_meta.file_type().is_symlink()
            || !parent_meta.file_type().is_dir()
        {
            return false;
        }
    }
    true
}

fn current_appimage() -> Result<PathBuf, UpdateError> {
    if let Some(path) = std::env::var_os("APPIMAGE") {
        let path = PathBuf::from(path);
        if is_safe_regular_appimage(&path) {
            return Ok(path);
        }
    }
    let exe = std::env::current_exe()
        .map_err(|error| UpdateError::Install(error.to_string()))?;
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".appimage") && is_safe_regular_appimage(&exe) {
        return Ok(exe);
    }
    Err(UpdateError::InstallBlocked("ota.reason_not_appimage"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_appimage_env_is_blocked_for_normal_binaries() {
        // Unit tests run as a normal binary, not an AppImage.
        let error = current_appimage().unwrap_err();
        assert!(matches!(
            error,
            UpdateError::InstallBlocked("ota.reason_not_appimage")
        ));
    }

    #[test]
    fn appimage_validator_rejects_relative_and_symlink_paths() {
        assert!(!is_safe_regular_appimage(Path::new("Flowy.AppImage")));
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("Flowy.AppImage");
        let link = dir.path().join("Flowy-link.AppImage");
        fs::write(&real, b"appimage").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(!is_safe_regular_appimage(&link));
    }
}
