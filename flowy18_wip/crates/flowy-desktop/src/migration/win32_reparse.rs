//! Low-level Windows kernel32 handle and reparse-point probes for safe store migration.

use flowy_core::fs;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use super::invalid;

pub(super) const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
pub(super) use flowy_core::fs::FILE_ATTRIBUTE_REPARSE_POINT;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_READ_DATA: u32 = 0x0001;
pub(super) const FILE_SHARE_READ: u32 = 0x0001;
const FILE_SHARE_WRITE: u32 = 0x0002;
const FILE_SHARE_DELETE: u32 = 0x0004;
pub(super) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_INFO_ATTRIBUTE_TAG: u32 = 9;
pub(super) const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub(super) const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[expect(
    unsafe_code,
    reason = "Win32 kernel32 FFI declarations for handle-pinned volume and reparse probes"
)]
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
pub(super) struct FileIdentity {
    volume_serial: u64,
    id: [u8; 16],
}

#[expect(
    unsafe_code,
    reason = "Win32 GetFileInformationByHandleEx(FileIdInfo) FFI reads handle identity"
)]
pub(super) fn file_identity(file: &File) -> io::Result<FileIdentity> {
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

pub(super) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = super::records::normalize_windows_prefix(&raw);
    PathBuf::from(stripped.as_ref())
}

#[expect(
    unsafe_code,
    reason = "Win32 GetFinalPathNameByHandleW FFI resolves canonical handle path"
)]
pub(super) fn canonical_handle_path(file: &File) -> io::Result<PathBuf> {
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

#[expect(
    unsafe_code,
    reason = "Win32 QueryDosDeviceW and GetDriveTypeW FFI verify direct local disk volume"
)]
pub(super) fn ensure_local_volume(root: &Path) -> io::Result<()> {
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

pub(super) fn ensure_local_disk_path(path: &Path) -> io::Result<()> {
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

#[expect(
    unsafe_code,
    reason = "Win32 DeviceIoControl(FSCTL_GET_REPARSE_POINT) FFI reads pinned junction target"
)]
pub(super) fn read_pinned_junction(file: &File) -> io::Result<PathBuf> {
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

#[expect(
    unsafe_code,
    reason = "Win32 GetFileInformationByHandleEx(FileAttributeTagInfo) FFI classifies reparse tag"
)]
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
pub(super) enum ReparseKind {
    None,
    /// Non-name-surrogate reparse point (for example `OneDrive` Cloud Files
    /// placeholders where `IsReparseTagNameSurrogate` is false).
    NonSurrogate,
    /// NTFS directory junction / mount point (`IO_REPARSE_TAG_MOUNT_POINT`).
    MountPoint,
    /// Symbolic link, app execution alias, or other name-surrogate link.
    Disallowed,
}

pub(super) const fn classify_reparse_tag(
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

pub(super) fn open_reparse_probe(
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

pub(super) fn inspect_handle(file: &File) -> io::Result<(bool, ReparseKind)> {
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

pub(super) fn reparse_error(path: &Path) -> io::Error {
    invalid(format!(
        "cannot migrate through a reparse point at {}",
        path.display()
    ))
}

pub(super) fn plain_directory_exists(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(metadata) if metadata.is_dir() => Ok(true),
        Some(_) => Err(invalid(format!(
            "expected a directory at {}",
            path.display()
        ))),
    }
}

pub(super) fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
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
