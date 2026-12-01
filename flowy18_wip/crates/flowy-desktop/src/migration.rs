//! One-time migration of the default Windows store before any app services open it.

mod records;

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::InstanceLock;

const MARKER: &str = ".flowystudio-data-layout";
const VERSION_1: &[u8] = b"1:Flowy/Flowy/data\n";
const VERSION: &[u8] = b"2:Flowy/Flowy/data\n";
const PENDING: &str = ".flowystudio-cutover-pending";
const STAGING: &str = ".flowystudio-migration-stage";
const STAGE_OWNER: &str = "flowystudio-migration.owner";
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The window and logging services are deliberately unopened at this point.
#[allow(unsafe_code)]
pub fn show_error(message: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }
    const MB_ICONERROR: u32 = 0x10;
    let text: Vec<u16> =
        message.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = "FlowyStudio"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // Both UTF-16 strings are terminated and live for the entire native call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        );
    }
}

pub fn prepare(
    target: &Path,
    legacy: &Path,
) -> io::Result<Option<InstanceLock>> {
    let parent = target
        .parent()
        .ok_or_else(|| invalid("missing data parent"))?;
    let base = parent
        .parent()
        .ok_or_else(|| invalid("missing AppData root"))?;
    plain_directory_exists(parent)?;
    plain_directory_exists(target)?;
    let marker = target.join(MARKER);
    if layout_version(&marker)? == Some(2) && !cutover_is_pending(parent)? {
        return Ok(None);
    }

    let migration_lock = startup_gate(parent)?;
    let layout = layout_version(&marker)?;
    if layout == Some(2) {
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    let legacy_available = legacy_exists(base, legacy)?;
    if layout == Some(1) {
        // The earlier development layout already has authoritative data.
        // Seal the rollback snapshot without importing it a second time.
        let _current = InstanceLock::acquire(target)?;
        if legacy_available {
            let legacy_lock = open_legacy(legacy)?;
            carry_opt_out(legacy, target)?;
            begin_cutover(parent)?;
            retire_legacy(&legacy_lock)?;
        }
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    if !legacy_available {
        if cutover_is_pending(parent)?
            || metadata(&parent.join(STAGING))?.is_some()
        {
            return Err(invalid(
                "unfinished migration requires the old data directory",
            ));
        }
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        return Ok(Some(migration_lock));
    }

    let legacy_lock = open_legacy(legacy)?;
    if !has_state(legacy)? {
        begin_cutover(parent)?;
        retire_legacy(&legacy_lock)?;
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    check_destination(target, legacy)?;
    let stage = create_stage(parent)?;
    copy_contents(legacy, &stage.data, true)?;
    carry_opt_out(legacy, &stage.data)?;
    records::relocate_and_validate(&stage.data, legacy, target)?;

    let mut stage_marker = File::create_new(stage.data.join(MARKER))?;
    stage_marker.write_all(VERSION)?;
    stage_marker.sync_all()?;
    drop(stage_marker);

    // An otherwise-empty directory may contain old diagnostic output. Save
    // it beside the real store instead of deleting anything to make room.
    check_destination(target, legacy)?;
    let displaced = if plain_directory_exists(target)? {
        let previous = sibling_path(parent, "previous")?;
        fs::rename(target, &previous)?;
        Some(previous)
    } else {
        None
    };
    let activate = || {
        // Recheck the exact directory detached from that path.
        if let Some(previous) = &displaced {
            check_destination(previous, legacy)?;
        }
        // The old executable write-opens this file before opening any data.
        // If activation fails, a retry can reopen the sealed snapshot read-only.
        begin_cutover(parent)?;
        retire_legacy(&legacy_lock)?;
        fs::rename(&stage.data, target)
    };
    if let Err(error) = activate() {
        if let Some(previous) = displaced
            && let Err(restore) = fs::rename(&previous, target)
        {
            return Err(io::Error::other(format!(
                "{error}; previous destination kept at {} ({restore})",
                previous.display()
            )));
        }
        return Err(error);
    }
    finish_cutover(parent);
    Ok(Some(migration_lock))
}

pub fn lock_override(
    target: &Path,
    canonical_target: &Path,
    legacy: &Path,
) -> io::Result<Option<InstanceLock>> {
    if !same_root(target, canonical_target) {
        return Ok(None);
    }
    if layout_version(&canonical_target.join(MARKER))
        .ok()
        .flatten()
        == Some(2)
    {
        return Ok(None);
    }
    let parent = canonical_target
        .parent()
        .ok_or_else(|| invalid("missing data parent"))?;
    plain_directory_exists(parent)?;
    let gate = startup_gate(parent)?;
    if layout_version(&canonical_target.join(MARKER))
        .ok()
        .flatten()
        != Some(2)
        && (cutover_is_pending(parent)?
            || metadata(&legacy.join("instance.lock"))?.is_some_and(|file| {
                file.is_file() && file.permissions().readonly()
            }))
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Finish the pending migration by starting FlowyStudio with its default data directory, or choose a different directory.",
        ));
    }
    Ok(Some(gate))
}

fn begin_cutover(parent: &Path) -> io::Result<()> {
    let path = parent.join(PENDING);
    if !cutover_is_pending(parent)? {
        flowy_core::persistence::atomic_write(&path, VERSION)?;
    }
    Ok(())
}

fn cutover_is_pending(parent: &Path) -> io::Result<bool> {
    let path = parent.join(PENDING);
    match metadata(&path)? {
        None => Ok(false),
        Some(file) if file.is_file() && fs::read(path)? == VERSION => Ok(true),
        Some(_) => Err(invalid("unrecognized FlowyStudio cutover marker")),
    }
}

fn finish_cutover(parent: &Path) {
    let cleanup = (|| {
        remove_stage(parent)?;
        if cutover_is_pending(parent)? {
            fs::remove_file(parent.join(PENDING))?;
        }
        Ok::<_, io::Error>(())
    })();
    if let Err(error) = cleanup {
        flowy_obs::record_boot_note(
            flowy_obs::BootNoteLevel::Warn,
            format!("stage=migration::cleanup error={error}"),
        );
    }
}

struct StagedData<'a> {
    parent: &'a Path,
    data: PathBuf,
}

impl Drop for StagedData<'_> {
    fn drop(&mut self) {
        let _ = remove_stage(self.parent);
    }
}

fn create_stage(parent: &Path) -> io::Result<StagedData<'_>> {
    remove_stage(parent)?;
    let dir = parent.join(STAGING);
    fs::create_dir(&dir)?;
    let mut owner = File::create_new(dir.join(STAGE_OWNER))?;
    owner.write_all(VERSION)?;
    owner.sync_all()?;
    let data = dir.join("data");
    fs::create_dir(&data)?;
    Ok(StagedData { parent, data })
}

fn remove_stage(parent: &Path) -> io::Result<()> {
    let dir = parent.join(STAGING);
    if !plain_directory_exists(&dir)? {
        return Ok(());
    }
    let owner = dir.join(STAGE_OWNER);
    // The process can stop between creating the directory and its owner
    // record. Never remove anything except an empty folder in that case.
    if metadata(&owner)?.is_none() {
        return fs::remove_dir(dir);
    }
    if fs::read(&owner)? != VERSION {
        return Err(invalid(
            "unrecognized FlowyStudio migration staging directory",
        ));
    }
    let data = dir.join("data");
    if plain_directory_exists(&data)? {
        fs::remove_dir_all(data)?;
    }
    fs::remove_file(owner)?;
    fs::remove_dir(dir)
}

fn carry_opt_out(source: &Path, target: &Path) -> io::Result<()> {
    if let Some(marker) = opt_out_marker(source)?
        && opt_out_marker(target)?.is_none()
    {
        let destination = flowy_obs::Telemetry::opt_out_marker(target);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_file(&marker, &destination)?;
    }
    Ok(())
}

fn same_root(first: &Path, second: &Path) -> bool {
    fn normalized(path: &Path) -> PathBuf {
        // On first install both the data directory and its parent can be
        // absent. Resolve the existing ancestor to compare drive aliases.
        path.ancestors()
            .find_map(|ancestor| {
                let canonical = fs::canonicalize(ancestor).ok()?;
                let suffix = path.strip_prefix(ancestor).ok()?;
                Some(canonical.join(suffix))
            })
            .unwrap_or_else(|| path.to_path_buf())
    }
    if first == second {
        return true;
    }
    let first = normalized(first);
    let second = normalized(second);
    first.components().count() == second.components().count()
        && first
            .components()
            .zip(second.components())
            .all(|(first, second)| {
                first
                    .as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&second.as_os_str().to_string_lossy())
            })
}

fn startup_gate(parent: &Path) -> io::Result<InstanceLock> {
    fs::create_dir_all(parent)?;
    let lock_path = parent.join("data-migration.lock");
    metadata(&lock_path)?;
    InstanceLock::acquire_file(&lock_path)
}

fn layout_version(marker: &Path) -> io::Result<Option<u8>> {
    let Some(file) = metadata(marker)? else {
        return Ok(None);
    };
    if file.is_file() {
        match fs::read(marker)?.as_slice() {
            VERSION_1 => return Ok(Some(1)),
            VERSION => return Ok(Some(2)),
            _ => {}
        }
    }
    Err(invalid("unrecognized FlowyStudio data layout"))
}

fn legacy_exists(base: &Path, legacy: &Path) -> io::Result<bool> {
    let relative = legacy.strip_prefix(base).map_err(invalid)?;
    let mut source = base.to_path_buf();
    for component in relative.components() {
        source.push(component);
        if !plain_directory_exists(&source)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn open_legacy(path: &Path) -> io::Result<File> {
    let lock_path = path.join("instance.lock");
    let sealed = metadata(&lock_path)?
        .is_some_and(|file| file.is_file() && file.permissions().readonly());
    OpenOptions::new()
        .read(true)
        .write(!sealed)
        .create(!sealed)
        .share_mode(0)
        .open(lock_path)
        .map_err(|error| {
            if error.raw_os_error() == Some(32) {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "Close the previous Flowy instance using {} and retry.",
                        path.display()
                    ),
                )
            } else {
                error
            }
        })
}

fn retire_legacy(lock: &File) -> io::Result<()> {
    let mut permissions = lock.metadata()?.permissions();
    if !permissions.readonly() {
        permissions.set_readonly(true);
        lock.set_permissions(permissions)?;
        lock.sync_all()?;
    }
    Ok(())
}

fn check_destination(target: &Path, legacy: &Path) -> io::Result<()> {
    if has_state(target)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "Both {} and {} contain user data. Choose a directory explicitly with FLOWY_DATA_DIR.",
                legacy.display(),
                target.display(),
            ),
        ));
    }
    if metadata(&target.join("instance.lock"))?.is_some() {
        // An active explicit-root instance may not have written any data yet.
        InstanceLock::acquire_file(&target.join("instance.lock"))?;
    }
    Ok(())
}

fn plain_directory_exists(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(metadata) if metadata.is_dir() => Ok(true),
        Some(_) => Err(invalid(format!(
            "expected a directory at {}",
            path.display()
        ))),
    }
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
                != 0 =>
        {
            Err(invalid(format!(
                "cannot migrate through a reparse point at {}",
                path.display()
            )))
        }
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn has_state(path: &Path) -> io::Result<bool> {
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

fn copy_contents(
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
        if is_directory(&from)? {
            fs::create_dir(&to)?;
            copy_contents(&from, &to, false)?;
        } else {
            copy_file(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut writer = File::create_new(to)?;
    io::copy(&mut File::open(from)?, &mut writer)?;
    writer.sync_all()
}

fn sibling_path(parent: &Path, kind: &str) -> io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(invalid)?
        .as_nanos();
    Ok(
        parent
            .join(format!(".migration-{}-{stamp}.{kind}", std::process::id())),
    )
}

#[cfg(test)]
struct Stage(PathBuf);

#[cfg(test)]
impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        let path = sibling_path(parent, "fixture")?;
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

#[cfg(test)]
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invalid(
    error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests;
