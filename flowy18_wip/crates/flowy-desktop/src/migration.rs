//! One-time migration of the default Windows store before any app services open it.

mod records;

use flowy_core::fs;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{SystemTime, UNIX_EPOCH};

use super::InstanceLock;

const MARKER: &str = ".flowystudio-data-layout";
const VERSION_1: &[u8] = b"1:Flowy/Flowy/data\n";
const VERSION: &[u8] = b"2:Flowy/Flowy/data\n";
const PENDING: &str = ".flowystudio-cutover-pending";
const STAGING: &str = ".flowystudio-migration-stage";
const STAGE_OWNER: &str = "flowystudio-migration.owner";
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_READ_DATA: u32 = 0x0001;
const FILE_SHARE_READ: u32 = 0x0001;
const FILE_SHARE_WRITE: u32 = 0x0002;
const FILE_SHARE_DELETE: u32 = 0x0004;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_INFO_ATTRIBUTE_TAG: u32 = 9;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;
const MAX_JUNCTION_HOPS: usize = 16;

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

fn carry_opt_out(source: &Path, target: &Path) -> io::Result<()> {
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

#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: *mut std::ffi::c_void,
        info_class: u32,
        info: *mut std::ffi::c_void,
        buffer_size: u32,
    ) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn QueryDosDeviceW(
        name: *const u16,
        target: *mut u16,
        capacity: u32,
    ) -> u32;
    fn GetFinalPathNameByHandleW(
        file: *mut std::ffi::c_void,
        path: *mut u16,
        capacity: u32,
        flags: u32,
    ) -> u32;
    fn DeviceIoControl(
        file: *mut std::ffi::c_void,
        code: u32,
        input: *mut std::ffi::c_void,
        input_size: u32,
        output: *mut std::ffi::c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut std::ffi::c_void,
    ) -> i32;
}

#[repr(C)]
#[derive(Default, PartialEq, Eq)]
struct FileIdentity {
    volume_serial: u64,
    id: [u8; 16],
}

#[allow(unsafe_code)]
fn file_identity(file: &File) -> io::Result<FileIdentity> {
    const FILE_ID_INFO_CLASS: u32 = 18;
    let mut identity = FileIdentity::default();
    let size =
        u32::try_from(std::mem::size_of::<FileIdentity>()).map_err(invalid)?;
    // SAFETY: FileIdentity matches FILE_ID_INFO, and the handle and output
    // stay live for the synchronous call.
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            (&raw mut identity).cast(),
            size,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(identity)
}

#[allow(unsafe_code)]
fn canonical_handle_path(file: &File) -> io::Result<PathBuf> {
    const WINDOWS_PATH_CAPACITY: u32 = 32_768;
    let mut path = vec![0u16; WINDOWS_PATH_CAPACITY as usize];
    // SAFETY: the handle stays open and path owns the advertised buffer.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            WINDOWS_PATH_CAPACITY,
            0,
        )
    };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= WINDOWS_PATH_CAPACITY {
        return Err(invalid(
            "legacy migration path exceeds the Windows path limit",
        ));
    }
    Ok(strip_verbatim_prefix(Path::new(
        &std::ffi::OsString::from_wide(&path[..len as usize]),
    )))
}

#[allow(unsafe_code)]
fn ensure_local_volume(root: &Path) -> io::Result<()> {
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const TARGET_CAPACITY: u32 = 32_768;
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return Err(invalid("legacy migration requires a drive root"));
    };
    let Prefix::Disk(drive_letter) = prefix.kind() else {
        return Err(invalid("legacy migration requires a drive root"));
    };
    let name = [u16::from(drive_letter), u16::from(b':'), 0];
    let mut device = vec![0u16; TARGET_CAPACITY as usize];
    // SAFETY: name is NUL terminated and device owns the advertised buffer.
    let count = unsafe {
        QueryDosDeviceW(name.as_ptr(), device.as_mut_ptr(), TARGET_CAPACITY)
    };
    if count == 0 {
        return Err(io::Error::last_os_error());
    }
    let target_len = device
        .iter()
        .position(|&unit| unit == 0)
        .ok_or_else(|| invalid("unterminated legacy drive mapping"))?;
    let target =
        String::from_utf16_lossy(&device[..target_len]).to_ascii_lowercase();
    // Direct Windows disk volumes only. Reject redirectors and substituted
    // drive names before attempting to open a path through that mapping.
    if !target.starts_with(r"\device\harddiskvolume")
        && !target.starts_with(r"\device\floppy")
    {
        return Err(invalid("legacy migration requires a direct local disk"));
    }
    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: wide is a NUL-terminated drive root and lives through the call.
    let drive = unsafe { GetDriveTypeW(wide.as_ptr()) };
    if !matches!(drive, DRIVE_FIXED | DRIVE_REMOVABLE) {
        return Err(invalid("legacy migration requires a local disk"));
    }
    Ok(())
}

fn ensure_local_disk_path(path: &Path) -> io::Result<()> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(invalid("legacy migration requires a local disk path"));
    };
    if !matches!(prefix.kind(), Prefix::Disk(_))
        || !matches!(components.next(), Some(Component::RootDir))
    {
        return Err(invalid("legacy migration requires a local disk path"));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn read_pinned_junction(file: &File) -> io::Result<PathBuf> {
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00a8;
    const MAX_REPARSE_BYTES: u32 = 16 * 1024;
    let mut buffer = vec![0u16; (MAX_REPARSE_BYTES / 2) as usize];
    let mut returned = 0;
    // SAFETY: the owned handle and aligned output buffer stay live for the
    // synchronous call. No input buffer or overlapped I/O is supplied.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null_mut(),
            0,
            buffer.as_mut_ptr().cast(),
            MAX_REPARSE_BYTES,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // REPARSE_DATA_BUFFER has two 8-byte headers for a mount point.
    // The substitute-name offset and length are byte counts.
    let tag = u32::from(buffer[0]) | (u32::from(buffer[1]) << 16);
    let payload_bytes = u32::from(buffer[2]);
    let offset = usize::from(buffer[4]);
    let length = usize::from(buffer[5]);
    if tag != IO_REPARSE_TAG_MOUNT_POINT
        || payload_bytes < 8
        || payload_bytes + 8 > returned
        || returned > MAX_REPARSE_BYTES
        || length == 0
        || !offset.is_multiple_of(2)
        || !length.is_multiple_of(2)
        || offset + length > payload_bytes as usize - 8
    {
        return Err(invalid("invalid legacy junction target metadata"));
    }
    let name = &buffer[8 + offset / 2..8 + usize::midpoint(offset, length)];
    if name.contains(&0) {
        return Err(invalid("invalid legacy junction target metadata"));
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(name)))
}

#[allow(unsafe_code)]
fn file_attribute_tag_info(file: &File) -> io::Result<FileAttributeTagInfo> {
    let mut info = FileAttributeTagInfo {
        file_attributes: 0,
        reparse_tag: 0,
    };
    let size = u32::try_from(std::mem::size_of::<FileAttributeTagInfo>())
        .map_err(invalid)?;
    // SAFETY: `file` is a valid open Windows handle for the entire FFI call,
    // and `info` is a properly aligned `FILE_ATTRIBUTE_TAG_INFO` matching
    // `FILE_INFO_ATTRIBUTE_TAG` (`FileAttributeTagInfo = 9`).
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_INFO_ATTRIBUTE_TAG,
            (&raw mut info).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReparseKind {
    None,
    /// Non-name-surrogate reparse point (for example `OneDrive` Cloud Files
    /// placeholders where `IsReparseTagNameSurrogate` is false).
    NonSurrogate,
    /// NTFS directory junction / mount point (`IO_REPARSE_TAG_MOUNT_POINT`).
    MountPoint,
    /// Symbolic link, app execution alias, or other name-surrogate link.
    Disallowed,
}

const fn classify_reparse_tag(
    attributes: u32,
    reparse_tag: u32,
) -> ReparseKind {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return ReparseKind::None;
    }
    if reparse_tag == IO_REPARSE_TAG_MOUNT_POINT {
        return ReparseKind::MountPoint;
    }
    if reparse_tag == 0
        || reparse_tag & REPARSE_TAG_NAME_SURROGATE != 0
        || reparse_tag == IO_REPARSE_TAG_APPEXECLINK
    {
        return ReparseKind::Disallowed;
    }
    ReparseKind::NonSurrogate
}

fn open_reparse_probe(
    path: &Path,
    share_delete: bool,
) -> io::Result<Option<File>> {
    let (access, share) = if share_delete {
        (
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
    } else {
        // Request data read (listing for directories) so the share mask
        // applies while this object is pinned.
        (FILE_READ_ATTRIBUTES | FILE_READ_DATA, FILE_SHARE_READ)
    };
    let mut options = OpenOptions::new();
    options.access_mode(access).share_mode(share).custom_flags(
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
    );
    match fs::open_with(path, &options) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn inspect_handle(file: &File) -> io::Result<(bool, ReparseKind)> {
    let attributes = file.metadata()?.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok((
            attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            ReparseKind::None,
        ));
    }
    let info = file_attribute_tag_info(file)?;
    let is_dir = info.file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let kind = classify_reparse_tag(info.file_attributes, info.reparse_tag);
    Ok((is_dir, kind))
}

fn reparse_error(path: &Path) -> io::Error {
    invalid(format!(
        "cannot migrate through a reparse point at {}",
        path.display()
    ))
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = records::normalize_windows_prefix(&raw);
    PathBuf::from(stripped.as_ref())
}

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

fn validate_junction_target(raw: &Path) -> io::Result<PathBuf> {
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

struct ResolvedLegacy {
    real_path: PathBuf,
    aliases: Vec<PathBuf>,
    _pinned: Vec<File>,
}

fn resolve_legacy(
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
        Ok(meta)
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 =>
        {
            let Some(handle) = open_reparse_probe(path, true)? else {
                return Ok(None);
            };
            let info = file_attribute_tag_info(&handle)?;
            match classify_reparse_tag(info.file_attributes, info.reparse_tag) {
                ReparseKind::None | ReparseKind::NonSurrogate => {
                    Ok(Some(handle.metadata()?))
                }
                ReparseKind::MountPoint | ReparseKind::Disallowed => {
                    Err(reparse_error(path))
                }
            }
        }
        Ok(meta) => Ok(Some(meta)),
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

fn copy_file(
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
