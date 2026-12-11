//! Legacy store state detection and handle-pinned reparse-safe directory tree copy.

use flowy_core::fs;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::invalid;
use super::win32_reparse::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, ReparseKind, file_identity,
    inspect_handle, metadata, open_reparse_probe, plain_directory_exists,
    reparse_error,
};

pub(super) fn carry_opt_out(source: &Path, target: &Path) -> io::Result<()> {
    if let Some(marker) = opt_out_marker(source)?
        && opt_out_marker(target)?.is_none()
    {
        let destination = flowy_obs::Telemetry::opt_out_marker(target);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let pinned = open_reparse_probe(&marker, false)?.ok_or_else(|| {
            invalid("telemetry preference changed during migration")
        })?;
        let (is_directory, kind) = inspect_handle(&pinned)?;
        if is_directory
            || matches!(kind, ReparseKind::MountPoint | ReparseKind::Disallowed)
        {
            return Err(reparse_error(&marker));
        }
        copy_file(&marker, &destination, &pinned, kind)?;
    }
    Ok(())
}

pub(super) fn has_state(path: &Path) -> io::Result<bool> {
    if !plain_directory_exists(path)? {
        return Ok(false);
    }
    if opt_out_marker(path)?.is_some() {
        return Ok(true);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !transient(&entry.file_name()) && has_files(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn opt_out_marker(root: &Path) -> io::Result<Option<PathBuf>> {
    let marker = flowy_obs::Telemetry::opt_out_marker(root);
    if let Some(parent) = marker.parent()
        && plain_directory_exists(parent)?
        && metadata(&marker)?.is_some_and(|file| file.is_file())
    {
        return Ok(Some(marker));
    }
    Ok(None)
}

fn has_files(path: &Path) -> io::Result<bool> {
    if !is_directory(path)? {
        return Ok(true);
    }
    for entry in fs::read_dir(path)? {
        if has_files(&entry?.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_directory(path: &Path) -> io::Result<bool> {
    metadata(path)?
        .map(|metadata| metadata.is_dir())
        .ok_or_else(|| invalid("data changed during migration"))
}

fn transient(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            "instance.lock"
                | "wake"
                | "wake.request"
                | "logs"
                | "backups"
                | "telemetry"
        )
    )
}

pub(super) fn copy_contents(
    source: &Path,
    target: &Path,
    at_root: bool,
) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if at_root && transient(&entry.file_name()) {
            continue;
        }
        let from = entry.path();
        let to = target.join(entry.file_name());
        let entry_handle = open_reparse_probe(&from, false)?
            .ok_or_else(|| invalid("data changed during migration"))?;
        let (is_dir, kind) = inspect_handle(&entry_handle)?;
        if matches!(kind, ReparseKind::MountPoint | ReparseKind::Disallowed) {
            return Err(reparse_error(&from));
        }
        if is_dir {
            fs::create_dir(&to)?;
            copy_contents(&from, &to, false)?;
        } else {
            copy_file(&from, &to, &entry_handle, kind)?;
        }
    }
    Ok(())
}

pub(super) fn copy_file(
    from: &Path,
    to: &Path,
    pinned: &File,
    kind: ReparseKind,
) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).share_mode(FILE_SHARE_READ);
    if kind == ReparseKind::None {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut reader = fs::open_with(from, &options)?;
    let (is_dir, opened_kind) = inspect_handle(&reader)?;
    if is_dir
        || matches!(
            opened_kind,
            ReparseKind::MountPoint | ReparseKind::Disallowed
        )
        || (kind == ReparseKind::None && opened_kind != ReparseKind::None)
        || file_identity(pinned)? != file_identity(&reader)?
    {
        return Err(reparse_error(from));
    }
    let mut writer = fs::create_new(to)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_all()
}
