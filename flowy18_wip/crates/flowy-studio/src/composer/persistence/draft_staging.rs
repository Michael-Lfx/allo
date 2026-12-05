//! Lazy staging for clipboard images & folded long pastes under
//! `<store_root>/composer_staged/`, plus 7-day orphan garbage collection with
//! fail-closed symlink / NTFS reparse-point safety.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::composer::persistence::draft_store::{
    path_is_link_or_reparse, validate_storage_root,
};

pub const STAGED_DIR_NAME: &str = "composer_staged";
pub const LONG_PASTE_MIN_BYTES: usize = 32 * 1024;
pub const LONG_PASTE_MIN_LINES: usize = 400;
pub const STAGED_GC_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

static NEXT_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

#[must_use]
pub fn should_fold_long_paste(text: &str) -> bool {
    text.len() >= LONG_PASTE_MIN_BYTES
        || text.lines().count() >= LONG_PASTE_MIN_LINES
}

#[must_use]
pub fn is_valid_staging_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn next_staging_id(prefix: &str) -> String {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{ts_ms:012x}-{seq}")
}

/// Resolves (creating if needed) `<store_root>/composer_staged` while rejecting
/// any symlink or NTFS reparse point along the path.
pub fn ensure_safe_staged_dir(store_root: &Path) -> io::Result<PathBuf> {
    let Some(safe_root) = validate_storage_root(store_root) else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe symlink or reparse root for composer_staged",
        ));
    };
    let dir = safe_root.join(STAGED_DIR_NAME);
    if fs::symlink_metadata(&dir).is_ok() {
        if path_is_link_or_reparse(&dir) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing symlink or reparse composer_staged dir",
            ));
        }
    } else {
        fs::create_dir_all(&dir)?;
    }
    crate::ports::resolve_safe_local_dir(&dir).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "composer_staged dir failed safety resolution",
        )
    })
}

/// Lazily stages large pasted UTF-8 text into `<store_root>/composer_staged/<id>.txt`.
pub fn stage_pasted_text(
    store_root: &Path,
    text: &str,
) -> io::Result<(String, PathBuf, usize, usize)> {
    let dir = ensure_safe_staged_dir(store_root)?;
    let staging_id = next_staging_id("paste");
    let file_path = dir.join(format!("{staging_id}.txt"));
    if path_is_link_or_reparse(&file_path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing symlink or reparse staged text target",
        ));
    }
    flowy_core::persistence::atomic_write(&file_path, text.as_bytes())?;
    let byte_len = text.len();
    let line_count = text.lines().count().max(1);
    Ok((staging_id, file_path, byte_len, line_count))
}

/// Lazily converts and stages a clipboard raster image as PNG under
/// `<store_root>/composer_staged/<id>.png`.
pub fn stage_clipboard_image(
    store_root: &Path,
    clipboard_image: &gpui::Image,
) -> io::Result<(String, PathBuf, u64)> {
    let png_bytes = encode_clipboard_image_as_png(clipboard_image)?;
    let dir = ensure_safe_staged_dir(store_root)?;
    let staging_id = next_staging_id("img");
    let file_path = dir.join(format!("{staging_id}.png"));
    if path_is_link_or_reparse(&file_path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing symlink or reparse staged image target",
        ));
    }
    flowy_core::persistence::atomic_write(&file_path, &png_bytes)?;
    Ok((staging_id, file_path, png_bytes.len() as u64))
}

/// Stages raw raster image bytes under `<store_root>/composer_staged/`.
///
/// Validates an explicit extension allowlist (`png`, `jpg`, `jpeg`, `webp`)
/// and fails closed on symlinks or NTFS reparse points.
pub fn stage_composer_image_bytes(
    store_root: &Path,
    bytes: &[u8],
    extension: &str,
) -> io::Result<(PathBuf, u64)> {
    let ext = match extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported raster image extension for composer staging",
            ));
        }
    };
    if bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty image payload cannot be staged",
        ));
    }
    let dir = ensure_safe_staged_dir(store_root)?;
    let staging_id = next_staging_id("art");
    let file_path = dir.join(format!("{staging_id}.{ext}"));
    if path_is_link_or_reparse(&file_path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing symlink or reparse staged image target",
        ));
    }
    flowy_core::persistence::atomic_write(&file_path, bytes)?;
    Ok((file_path, bytes.len() as u64))
}

fn encode_clipboard_image_as_png(
    clipboard_image: &gpui::Image,
) -> io::Result<Vec<u8>> {
    if clipboard_image.format == gpui::ImageFormat::Png {
        return Ok(clipboard_image.bytes.clone());
    }
    let img_fmt = match clipboard_image.format {
        gpui::ImageFormat::Png => image::ImageFormat::Png,
        gpui::ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        gpui::ImageFormat::Webp => image::ImageFormat::WebP,
        gpui::ImageFormat::Gif => image::ImageFormat::Gif,
        gpui::ImageFormat::Bmp => image::ImageFormat::Bmp,
        gpui::ImageFormat::Tiff => image::ImageFormat::Tiff,
        gpui::ImageFormat::Ico => image::ImageFormat::Ico,
        gpui::ImageFormat::Pnm => image::ImageFormat::Pnm,
        gpui::ImageFormat::Svg => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "svg clipboard images are not rasterized",
            ));
        }
    };
    let decoded =
        image::load_from_memory_with_format(&clipboard_image.bytes, img_fmt)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let mut out = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(out)
}

/// Safely reads staged UTF-8 text by `staging_id` via `open_safe_local_regular_file`.
#[must_use]
pub fn read_staged_text(store_root: &Path, staging_id: &str) -> Option<String> {
    if !is_valid_staging_id(staging_id) {
        return None;
    }
    let safe_root = validate_storage_root(store_root)?;
    let dir = safe_root.join(STAGED_DIR_NAME);
    if path_is_link_or_reparse(&dir) {
        return None;
    }
    let safe_dir = crate::ports::resolve_safe_local_dir(&dir)?;
    let file_path = safe_dir.join(format!("{staging_id}.txt"));
    let (_, mut file, _) =
        crate::ports::open_safe_local_regular_file(&file_path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    String::from_utf8(bytes).ok()
}

/// Deletes unreferenced staged files older than 7 days while failing closed on
/// any symlink / NTFS reparse directory or entry.
pub fn gc_orphan_staged_files(
    store_root: &Path,
    referenced_staging_ids: &HashSet<String>,
    referenced_path_keys: &HashSet<String>,
    now: SystemTime,
) -> usize {
    let Some(safe_root) = validate_storage_root(store_root) else {
        return 0;
    };
    let dir = safe_root.join(STAGED_DIR_NAME);
    let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
        return 0;
    };
    if dir_meta.file_type().is_symlink()
        || crate::ports::is_link_or_unsafe_reparse(&dir, &dir_meta)
        || !dir_meta.is_dir()
    {
        tracing::warn!(
            target: "flowy.composer",
            dir = %dir.display(),
            "refusing staged GC inside unsafe symlink or reparse directory"
        );
        return 0;
    }
    let Some(safe_dir) = crate::ports::resolve_safe_local_dir(&dir) else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(&safe_dir) else {
        return 0;
    };
    let max_age = Duration::from_secs(STAGED_GC_MAX_AGE_SECS);
    let mut deleted = 0_usize;
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if meta.file_type().is_symlink()
            || crate::ports::is_link_or_unsafe_reparse(&entry_path, &meta)
            || !meta.is_file()
        {
            continue;
        }
        let stem_referenced = entry_path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| referenced_staging_ids.contains(stem));
        let path_referenced = referenced_path_keys.contains(
            &crate::ports::canonical_path_key(&entry_path.to_string_lossy()),
        );
        if stem_referenced || path_referenced {
            continue;
        }
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(mtime) else {
            continue;
        };
        if age > max_age && fs::remove_file(&entry_path).is_ok() {
            deleted += 1;
        }
    }
    deleted
}
