//! Cross-OS fail-closed file opening with non-following handle pinning.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf, Prefix};

#[derive(Debug)]
pub struct PinnedFile {
    pub file: File,
    #[doc(hidden)]
    pub _ancestors: Vec<File>,
}

fn inv(m: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, m)
}

fn rel_parts(rel: &Path) -> io::Result<Vec<&OsStr>> {
    let mut out = Vec::new();
    for c in rel.components() {
        let Component::Normal(p) = c else {
            return Err(inv("bad rel"));
        };
        out.push(p);
    }
    (!out.is_empty())
        .then_some(out)
        .ok_or_else(|| inv("empty rel"))
}

fn parse_local_abs(path: &Path) -> io::Result<(PathBuf, Vec<OsString>)> {
    let raw = path.to_string_lossy();
    let bad_pfx = raw.starts_with(r"\??\")
        || raw.starts_with("/??/")
        || raw.strip_prefix(r"\\?\").map_or_else(
            || raw.starts_with(r"\\") || raw.starts_with("//"),
            |r| !matches!(r.as_bytes(), [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic()),
        );
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.contains("://")
        || bad_pfx
        || !path.is_absolute()
        || crate::tools::has_reserved_device_component(path)
    {
        return Err(inv("unsafe local path"));
    }
    let trim = raw.trim_end_matches(['/', '\\']);
    if trim.is_empty() || trim.ends_with(':') {
        return Err(inv("unsafe local path"));
    }
    let (mut base, mut parts, mut disk, mut root) =
        (PathBuf::new(), Vec::new(), false, false);
    for c in Path::new(trim).components() {
        match c {
            Component::Prefix(p)
                if matches!(
                    p.kind(),
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_)
                ) =>
            {
                disk = true;
                base.push(c.as_os_str());
            }
            Component::RootDir => {
                root |= disk;
                base.push(c.as_os_str());
            }
            Component::Normal(n) => parts.push(n.to_os_string()),
            _ => return Err(inv("unsafe component")),
        }
    }
    if (disk && !root) || parts.is_empty() {
        return Err(inv("incomplete path"));
    }
    Ok((base, parts))
}

#[cfg(windows)]
pub fn validate_windows_name(name: &OsStr) -> io::Result<()> {
    let s = name.to_str().ok_or_else(|| inv("non-utf8"))?;
    let bad = |c: char| c.is_control() || ":/\\<>\"|?*".contains(c);
    if s.is_empty()
        || matches!(s, "." | "..")
        || s.ends_with(['.', ' '])
        || s.chars().any(bad)
        || crate::tools::has_reserved_device_component(Path::new(s))
    {
        return Err(inv("unsafe Windows component"));
    }
    Ok(())
}

#[cfg(windows)]
fn parse_win_root(root: &Path) -> io::Result<(PathBuf, Vec<OsString>)> {
    let mut it = root.components();
    let (true, Some(Component::Prefix(p))) = (root.is_absolute(), it.next())
    else {
        return Err(inv("invalid root"));
    };
    match p.kind() {
        Prefix::Disk(_) => {}
        Prefix::UNC(a, b) => {
            validate_windows_name(a)?;
            validate_windows_name(b)?;
        }
        _ => return Err(inv("unsupported prefix")),
    }
    if !matches!(it.next(), Some(Component::RootDir)) {
        return Err(inv("not qualified"));
    }
    let mut base = PathBuf::from(p.as_os_str());
    base.push(Component::RootDir.as_os_str());
    let mut parts = Vec::new();
    for c in it {
        let Component::Normal(n) = c else {
            return Err(inv("traversal"));
        };
        validate_windows_name(n)?;
        parts.push(n.to_os_string());
    }
    Ok((base, parts))
}

#[cfg(windows)]
pub fn validate_windows_root(root: &Path) -> io::Result<()> {
    parse_win_root(root).map(|_| ())
}

#[cfg(windows)]
fn is_verified_cloud_reparse(path: &Path, meta: &std::fs::Metadata) -> bool {
    let os_path = flowy_core::persistence::windows_extended_path(path);
    !meta.file_type().is_symlink()
        && std::fs::read_link(&os_path).is_err_and(|e| {
            !matches!(
                e.kind(),
                ErrorKind::PermissionDenied | ErrorKind::NotFound
            )
        })
}

#[cfg(windows)]
fn walk_win(
    mut cur: PathBuf,
    parts: &[OsString],
    strict_from: usize,
    cloud: bool,
) -> io::Result<PinnedFile> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const REPARSE: u32 = 0x0400;
    let open_dir = |p: &Path| -> io::Result<(File, std::fs::Metadata)> {
        let os_p = flowy_core::persistence::windows_extended_path(p);
        let h = OpenOptions::new()
            .access_mode(0)
            .share_mode(3)
            .custom_flags(0x0220_0000)
            .open(&os_p)?;
        let m = h.metadata()?;
        (m.file_attributes() & 0x0010 != 0)
            .then_some((h, m))
            .ok_or_else(|| inv("not dir"))
    };
    let (leaf, dirs) = parts.split_last().ok_or_else(|| inv("empty"))?;
    let mut ancs = vec![open_dir(&cur)?.0];
    for (i, d) in dirs.iter().enumerate() {
        cur.push(d);
        let (h, m) = open_dir(&cur)?;
        let sym = m.file_type().is_symlink();
        if i >= strict_from
            && (sym || m.file_attributes() & REPARSE != 0)
            && !(cloud && is_verified_cloud_reparse(&cur, &m))
        {
            return Err(inv("reparse dir rejected"));
        }
        ancs.push(h);
    }
    cur.push(leaf);
    let leaf_os = flowy_core::persistence::windows_extended_path(&cur);
    let probe = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(&leaf_os)?;
    let m = probe.metadata()?;
    if m.file_type().is_symlink() {
        return Err(inv("not regular file"));
    }
    let file = if m.file_attributes() & REPARSE != 0 {
        if !(cloud && is_verified_cloud_reparse(&cur, &m)) {
            return Err(inv("not regular file"));
        }
        drop(probe);
        // Reopen verified non-symlink cloud placeholder without
        // FILE_FLAG_OPEN_REPARSE_POINT so dehydrated OneDrive files hydrate.
        let hydrated =
            OpenOptions::new().read(true).share_mode(1).open(&leaf_os)?;
        let hm = hydrated.metadata()?;
        let lmeta = std::fs::symlink_metadata(&leaf_os)?;
        let still_safe = !lmeta.file_type().is_symlink()
            && (lmeta.file_attributes() & REPARSE == 0
                || is_verified_cloud_reparse(&cur, &lmeta));
        if !hm.is_file() || hm.file_type().is_symlink() || !still_safe {
            return Err(inv("not regular file"));
        }
        hydrated
    } else if !m.is_file() {
        return Err(inv("not regular file"));
    } else {
        probe
    };
    Ok(PinnedFile {
        file,
        _ancestors: ancs,
    })
}

#[cfg(windows)]
fn open_pinned_relative_win(
    root: &Path,
    rel: &Path,
    allow_cloud: bool,
) -> io::Result<PinnedFile> {
    let (base, mut parts) = parse_win_root(root)?;
    let rparts = rel_parts(rel)?;
    for p in &rparts {
        validate_windows_name(p)?;
    }
    let strict_from = parts.len().saturating_sub(1);
    parts.extend(rparts.into_iter().map(OsStr::to_os_string));
    walk_win(base, &parts, strict_from, allow_cloud)
}

#[cfg(windows)]
pub fn open_pinned_relative(root: &Path, rel: &Path) -> io::Result<PinnedFile> {
    open_pinned_relative_win(root, rel, false)
}

/// Like [`open_pinned_relative`], but allows verified non-symlink Windows
/// cloud-sync placeholders (e.g. `OneDrive` `Documents`/`Desktop`) to hydrate
/// cleanly while still rejecting all symlinks and NTFS junctions.
#[cfg(windows)]
pub fn open_pinned_relative_allowing_cloud(
    root: &Path,
    rel: &Path,
) -> io::Result<PinnedFile> {
    open_pinned_relative_win(root, rel, true)
}

#[cfg(windows)]
pub fn open_pinned_absolute(path: &Path) -> io::Result<PinnedFile> {
    let (base, parts) = parse_local_abs(path)?;
    walk_win(base, &parts, 0, true)
}

#[cfg(unix)]
fn walk_unix(parts: &[OsString], strict_from: usize) -> io::Result<PinnedFile> {
    use rustix::fs::{Mode, OFlags, openat};
    let (leaf, dirs) = parts.split_last().ok_or_else(|| inv("empty"))?;
    let map = |e: rustix::io::Errno| {
        if e == rustix::io::Errno::LOOP || e == rustix::io::Errno::NOTDIR {
            inv("symlink or non-directory")
        } else {
            e.into()
        }
    };
    let base = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut ancs = vec![File::open("/")?];
    for (i, d) in dirs.iter().enumerate() {
        let fl = if i >= strict_from {
            base | OFlags::NOFOLLOW
        } else {
            base
        };
        let par = ancs.last().ok_or_else(|| inv("no root"))?;
        ancs.push(File::from(
            openat(par, d.as_os_str(), fl, Mode::empty()).map_err(map)?,
        ));
    }
    let par = ancs.last().ok_or_else(|| inv("no parent"))?;
    let fl =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(
        openat(par, leaf.as_os_str(), fl, Mode::empty()).map_err(map)?,
    );
    let m = file.metadata()?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err(inv("not file"));
    }
    Ok(PinnedFile {
        file,
        _ancestors: ancs,
    })
}

#[cfg(unix)]
pub fn open_pinned_relative(root: &Path, rel: &Path) -> io::Result<PinnedFile> {
    if !root.is_absolute() {
        return Err(inv("root not absolute"));
    }
    let mut parts = Vec::new();
    for c in root.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(p) => parts.push(p.to_os_string()),
            _ => return Err(inv("root traversal")),
        }
    }
    let strict_from = parts.len().saturating_sub(1);
    parts.extend(rel_parts(rel)?.into_iter().map(OsStr::to_os_string));
    walk_unix(&parts, strict_from)
}

#[cfg(unix)]
pub fn open_pinned_relative_allowing_cloud(
    root: &Path,
    rel: &Path,
) -> io::Result<PinnedFile> {
    open_pinned_relative(root, rel)
}

#[cfg(unix)]
pub fn open_pinned_absolute(path: &Path) -> io::Result<PinnedFile> {
    let (_, parts) = parse_local_abs(path)?;
    #[cfg(target_os = "macos")]
    let parts = if parts.first().is_some_and(|p| p == "var" || p == "tmp") {
        std::iter::once(OsString::from("private"))
            .chain(parts)
            .collect()
    } else {
        parts
    };
    walk_unix(&parts, 0)
}

#[cfg(not(any(windows, unix)))]
pub fn open_pinned_relative(_: &Path, _: &Path) -> io::Result<PinnedFile> {
    Err(io::Error::new(ErrorKind::Unsupported, "unsupported"))
}
#[cfg(not(any(windows, unix)))]
pub fn open_pinned_relative_allowing_cloud(
    _: &Path,
    _: &Path,
) -> io::Result<PinnedFile> {
    Err(io::Error::new(ErrorKind::Unsupported, "unsupported"))
}
#[cfg(not(any(windows, unix)))]
pub fn open_pinned_absolute(_: &Path) -> io::Result<PinnedFile> {
    Err(io::Error::new(ErrorKind::Unsupported, "unsupported"))
}
