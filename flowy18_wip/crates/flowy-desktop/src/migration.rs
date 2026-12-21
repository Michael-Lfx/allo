//! One-time migration of the default Windows store before any app services open it.

mod legacy_resolution;
mod records;
mod tree_copy;
mod win32_reparse;

use flowy_core::fs;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::InstanceLock;
use legacy_resolution::resolve_legacy;
use tree_copy::{carry_opt_out, copy_contents, has_state};
use win32_reparse::{metadata, plain_directory_exists};

#[cfg(test)]
use legacy_resolution::{MAX_JUNCTION_HOPS, validate_junction_target};
#[cfg(test)]
use tree_copy::copy_file;
#[cfg(test)]
use win32_reparse::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    IO_REPARSE_TAG_APPEXECLINK, IO_REPARSE_TAG_MOUNT_POINT, ReparseKind,
    classify_reparse_tag, ensure_local_disk_path, open_reparse_probe,
    strip_verbatim_prefix,
};

const MARKER: &str = ".flowystudio-data-layout";
const VERSION_1: &[u8] = b"1:Flowy/Flowy/data\n";
const VERSION: &[u8] = b"2:Flowy/Flowy/data\n";
const PENDING: &str = ".flowystudio-cutover-pending";
const STAGING: &str = ".flowystudio-migration-stage";
const STAGE_OWNER: &str = "flowystudio-migration.owner";

/// The window and logging services are deliberately unopened at this point.
#[expect(
    unsafe_code,
    reason = "Win32 MessageBoxW FFI displays startup error before GPUI window creation"
)]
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
    // SAFETY: `text` and `caption` are NUL-terminated UTF-16 buffers that stay
    // alive for the synchronous `MessageBoxW` call; null `owner` is valid for
    // an unowned dialog.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        );
    }
}

/// A package cannot initiate the old product's cutover. Serialize startup
/// with any migration tool and refuse incomplete layouts without opening
/// or retiring a legacy lock.
pub fn prepare_packaged(target: &Path) -> io::Result<Option<InstanceLock>> {
    let parent = target
        .parent()
        .ok_or_else(|| invalid("missing data parent"))?;
    plain_directory_exists(parent)?;
    plain_directory_exists(target)?;
    let gate = startup_gate(parent)?;
    plain_directory_exists(parent)?;
    plain_directory_exists(target)?;
    if cutover_is_pending(parent)?
        || layout_version(&target.join(MARKER))? == Some(1)
    {
        return Err(invalid(
            "Finish the existing data migration before starting this package.",
        ));
    }
    flowy_core::persistence::ensure_no_symlink_components(
        &target.join("logs"),
    )?;
    Ok(Some(gate))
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
    plain_directory_exists(parent)?;
    plain_directory_exists(target)?;
    let layout = layout_version(&marker)?;
    if layout == Some(2) {
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    let legacy_resolved = resolve_legacy(base, legacy, parent, target)?;
    if layout == Some(1) {
        // The earlier development layout already has authoritative data.
        // Seal the rollback snapshot without importing it a second time.
        let _current = InstanceLock::acquire(target)?;
        if let Some(resolved) = &legacy_resolved {
            let legacy_lock = open_legacy(&resolved.real_path)?;
            carry_opt_out(&resolved.real_path, target)?;
            begin_cutover(parent)?;
            retire_legacy(&legacy_lock)?;
        }
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    let Some(resolved) = legacy_resolved else {
        if cutover_is_pending(parent)?
            || metadata(&parent.join(STAGING))?.is_some()
        {
            return Err(invalid(
                "unfinished migration requires the old data directory",
            ));
        }
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        return Ok(Some(migration_lock));
    };

    let legacy_lock = open_legacy(&resolved.real_path)?;
    if !has_state(&resolved.real_path)? {
        begin_cutover(parent)?;
        retire_legacy(&legacy_lock)?;
        flowy_core::persistence::atomic_write(&marker, VERSION)?;
        finish_cutover(parent);
        return Ok(Some(migration_lock));
    }
    check_destination(target, legacy)?;
    let stage = create_stage(parent)?;
    copy_contents(&resolved.real_path, &stage.data, true)?;
    carry_opt_out(&resolved.real_path, &stage.data)?;
    let old_roots: Vec<&Path> =
        resolved.aliases.iter().map(PathBuf::as_path).collect();
    records::relocate_and_validate(&stage.data, &old_roots, target)?;

    let mut stage_marker = fs::create_new(stage.data.join(MARKER))?;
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
    let parent = canonical_target
        .parent()
        .ok_or_else(|| invalid("missing data parent"))?;
    let base = parent
        .parent()
        .ok_or_else(|| invalid("missing AppData root"))?;
    plain_directory_exists(parent)?;
    plain_directory_exists(canonical_target)?;
    if layout_version(&canonical_target.join(MARKER))
        .ok()
        .flatten()
        == Some(2)
    {
        return Ok(None);
    }
    let gate = startup_gate(parent)?;
    plain_directory_exists(parent)?;
    plain_directory_exists(canonical_target)?;
    if layout_version(&canonical_target.join(MARKER))
        .ok()
        .flatten()
        != Some(2)
    {
        let pending = if cutover_is_pending(parent)? {
            true
        } else if let Some(resolved) =
            resolve_legacy(base, legacy, parent, canonical_target)?
        {
            metadata(&resolved.real_path.join("instance.lock"))?.is_some_and(
                |file| file.is_file() && file.permissions().readonly(),
            )
        } else {
            false
        };
        if pending {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Finish the pending migration by starting FlowyStudio with its default data directory, or choose a different directory.",
            ));
        }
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
    let mut owner = fs::create_new(dir.join(STAGE_OWNER))?;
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

fn open_legacy(path: &Path) -> io::Result<File> {
    let lock_path = path.join("instance.lock");
    let sealed = metadata(&lock_path)?
        .is_some_and(|file| file.is_file() && file.permissions().readonly());
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(!sealed)
        .create(!sealed)
        .share_mode(0);
    fs::open_with(lock_path, &options).map_err(|error| {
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
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(invalid)?
            .as_nanos();
        let path = parent.join(format!(
            ".migration-{}-{stamp}-{seq}.fixture",
            std::process::id()
        ));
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
