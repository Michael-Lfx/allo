//! Shared bounded asynchronous LRU image thumbnail cache (`<= 48` entries,
//! long edge `<= 256px`).
//!
//! Keeps [`ImageThumbnailCache::request_thumbnail`] strictly **zero-syscall**
//! on the GPUI UI thread (pure lexical UNC/device/absolute validation +
//! `canonical_path_key` lookup). All filesystem validation, metadata reading,
//! fail-closed opening ([`crate::ports::open_safe_local_regular_file`]), and
//! `image = "0.25"` decoding/downscaling execute exclusively on GPUI's
//! background executor. Failures are memoized per canonical key so missing,
//! unsafe, or corrupt files never trigger per-frame retry storms.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::{App, Context, RenderImage, Window};
use image::imageops::FilterType;
use image::{Frame, ImageDecoder as _, ImageReader, Limits, RgbaImage};

/// Maximum number of cached thumbnail outcomes (`Ready` + memoized `Unavailable`).
pub const MAX_THUMBNAIL_CACHE_ENTRIES: usize = 48;
/// Maximum long edge (pixels) for decoded thumbnails.
pub const MAX_THUMBNAIL_EDGE_PX: u32 = 256;

const MAX_SOURCE_IMAGE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_DECODE_SIDE: u32 = 16_384;
const MAX_DECODE_PIXELS: u64 = 64_000_000;
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

/// File identity metadata captured on the background worker when decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThumbnailFileStamp {
    mtime_nanos: u128,
    byte_len: u64,
}

struct DecodedThumbnail {
    image: Arc<RenderImage>,
    stamp: ThumbnailFileStamp,
}

/// Renderable state returned by [`ImageThumbnailCache::request_thumbnail`].
#[derive(Clone, Debug)]
pub enum ThumbnailState {
    Loading,
    Ready(Arc<RenderImage>),
    Unavailable,
}

impl ThumbnailState {
    #[cfg(test)]
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    #[cfg(test)]
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    #[must_use]
    pub const fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }
}

#[derive(Clone)]
enum CachedEntryKind {
    Ready {
        image: Arc<RenderImage>,
        stamp: ThumbnailFileStamp,
    },
    Unavailable,
}

#[derive(Clone)]
struct CachedEntry {
    kind: CachedEntryKind,
    last_used_tick: u64,
}

/// Bounded asynchronous LRU cache of downscaled GPUI [`RenderImage`] thumbnails.
pub struct ImageThumbnailCache {
    max_entries: usize,
    tick: u64,
    entries: HashMap<String, CachedEntry>,
    in_flight: HashSet<String>,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl std::fmt::Debug for ImageThumbnailCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ready_bytes: u64 = self
            .entries
            .values()
            .filter_map(|entry| match entry.kind {
                CachedEntryKind::Ready { stamp, .. } => Some(stamp.byte_len),
                CachedEntryKind::Unavailable => None,
            })
            .sum();
        f.debug_struct("ImageThumbnailCache")
            .field("max_entries", &self.max_entries)
            .field("entries", &self.entries.len())
            .field("in_flight", &self.in_flight.len())
            .field("pending_drops", &self.pending_drops.len())
            .field("ready_source_bytes", &ready_bytes)
            .finish()
    }
}

impl Default for ImageThumbnailCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageThumbnailCache {
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(MAX_THUMBNAIL_CACHE_ENTRIES)
    }

    #[must_use]
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            tick: 0,
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            pending_drops: Vec::new(),
        }
    }

    /// Releases GPU atlas textures for evicted thumbnails once a window is
    /// available on render.
    pub fn drain_evicted_images(&mut self, window: &mut Window, cx: &mut App) {
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    /// Returns the cached thumbnail state for `path`, scheduling one background
    /// decode if not yet cached or in flight.
    ///
    /// Performs **zero filesystem syscalls** on the UI thread: lexically unsafe
    /// inputs (relative paths, UNC shares, NT device prefixes, URI schemes, NUL
    /// bytes) fail closed synchronously with `in_flight == 0`, while filesystem
    /// validation and decoding run on `cx.background_executor()`.
    pub fn request_thumbnail(
        &mut self,
        path: &Path,
        cx: &mut Context<'_, Self>,
    ) -> ThumbnailState {
        let Some(cache_key) = lexical_cache_key(path) else {
            return ThumbnailState::Unavailable;
        };

        if let Some(entry) = self.entries.get_mut(&cache_key) {
            self.tick = self.tick.wrapping_add(1);
            entry.last_used_tick = self.tick;
            return match &entry.kind {
                CachedEntryKind::Ready { image, .. } => {
                    ThumbnailState::Ready(image.clone())
                }
                CachedEntryKind::Unavailable => ThumbnailState::Unavailable,
            };
        }

        if !self.in_flight.insert(cache_key.clone()) {
            return ThumbnailState::Loading;
        }

        let target_path = path.to_path_buf();
        let job = cx
            .background_executor()
            .spawn(async move { decode_thumbnail_blocking(&target_path) });
        cx.spawn(async move |weak, cx| {
            let decoded = job.await;
            let _ = weak.update(cx, |cache, cx| {
                cache.finish_load(cache_key, decoded, cx);
            });
        })
        .detach();

        ThumbnailState::Loading
    }

    fn finish_load(
        &mut self,
        cache_key: String,
        decoded: Option<DecodedThumbnail>,
        cx: &mut Context<'_, Self>,
    ) {
        self.in_flight.remove(&cache_key);
        self.tick = self.tick.wrapping_add(1);
        let kind = match decoded {
            Some(DecodedThumbnail { image, stamp }) => {
                CachedEntryKind::Ready { image, stamp }
            }
            None => CachedEntryKind::Unavailable,
        };
        let entry = CachedEntry {
            kind,
            last_used_tick: self.tick,
        };
        if let Some(prev) = self.entries.insert(cache_key, entry)
            && let CachedEntryKind::Ready { image, .. } = prev.kind
        {
            self.pending_drops.push(image);
        }
        self.evict_lru_if_needed();
        cx.notify();
    }

    fn evict_lru_if_needed(&mut self) {
        while self.entries.len() > self.max_entries {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_tick)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key)
                && let CachedEntryKind::Ready { image, .. } = removed.kind
            {
                self.pending_drops.push(image);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_drop_count(&self) -> usize {
        self.pending_drops.len()
    }

    #[cfg(test)]
    pub(crate) fn stamp_for(&self, path: &Path) -> Option<(u128, u64)> {
        let key = lexical_cache_key(path)?;
        match self.entries.get(&key)?.kind {
            CachedEntryKind::Ready { stamp, .. } => {
                Some((stamp.mtime_nanos, stamp.byte_len))
            }
            CachedEntryKind::Unavailable => None,
        }
    }
}

/// Pure zero-I/O lexical validation and canonical key derivation for UI-thread
/// cache lookup. Permits Windows extended-length disk roots (`\\?\C:\...`)
/// while rejecting relative paths, UNC shares, NT device namespaces, URIs, and
/// NUL bytes via [`crate::ports::has_unc_or_device_prefix`].
fn lexical_cache_key(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.contains("://")
        || crate::ports::has_unc_or_device_prefix(&raw)
        || !path.is_absolute()
    {
        return None;
    }
    let key = crate::ports::canonical_path_key(&raw);
    (!key.is_empty()).then_some(key)
}

/// Fail-closed background loader: re-validates via
/// [`crate::ports::open_safe_local_regular_file`] (symlink, NTFS reparse point,
/// UNC/device, and TOCTOU checks), enforces byte & decode limits, applies EXIF
/// orientation, preserves aspect ratio to `<= 256px` long edge, and converts
/// RGBA to GPUI BGRA [`RenderImage`].
fn decode_thumbnail_blocking(path: &Path) -> Option<DecodedThumbnail> {
    let raw = path.to_string_lossy();
    if crate::ports::has_unc_or_device_prefix(&raw) {
        return None;
    }
    let (_, file, meta) =
        crate::ports::open_safe_local_regular_file(path).ok()?;
    let byte_len = meta.len();
    if byte_len == 0 || byte_len > MAX_SOURCE_IMAGE_BYTES {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let mut bytes =
        Vec::with_capacity((byte_len as usize).min(4 * 1024 * 1024));
    let mut limited = file.take(MAX_SOURCE_IMAGE_BYTES + 1);
    limited.read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_SOURCE_IMAGE_BYTES {
        return None;
    }
    let image = decode_thumbnail_bytes(&bytes)?;
    Some(DecodedThumbnail {
        image,
        stamp: ThumbnailFileStamp {
            mtime_nanos,
            byte_len,
        },
    })
}

fn decode_thumbnail_bytes(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS
        || decoder.total_bytes() > MAX_DECODE_ALLOC_BYTES
    {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);

    let (dw, dh) = (decoded.width(), decoded.height());
    let resized = if dw > MAX_THUMBNAIL_EDGE_PX || dh > MAX_THUMBNAIL_EDGE_PX {
        decoded.resize(
            MAX_THUMBNAIL_EDGE_PX,
            MAX_THUMBNAIL_EDGE_PX,
            FilterType::Triangle,
        )
    } else {
        decoded
    };
    Some(rgba_to_gpui_render_image(resized.into_rgba8()))
}

fn rgba_to_gpui_render_image(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(rgba)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use image::{ImageFormat, Rgba};
    use std::path::PathBuf;
    use std::time::SystemTime;

    fn temp_media_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-media-{tag}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp media dir");
        dir
    }

    fn write_solid_image(
        path: &Path,
        width: u32,
        height: u32,
        format: ImageFormat,
    ) {
        let img =
            RgbaImage::from_pixel(width, height, Rgba([220, 80, 40, 255]));
        if format == ImageFormat::Jpeg {
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            rgb.save_with_format(path, format).expect("save jpeg");
        } else {
            img.save_with_format(path, format).expect("save image");
        }
    }

    #[gpui::test]
    fn decodes_png_jpeg_webp_and_downscales_preserving_aspect_ratio(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = temp_media_dir("formats");
        let png = dir.join("landscape.png");
        let jpg = dir.join("portrait.jpg");
        let webp = dir.join("wide.webp");
        let small = dir.join("small.png");
        write_solid_image(&png, 640, 320, ImageFormat::Png);
        write_solid_image(&jpg, 512, 1024, ImageFormat::Jpeg);
        write_solid_image(&webp, 400, 200, ImageFormat::WebP);
        write_solid_image(&small, 96, 48, ImageFormat::Png);

        let cache = cx.update(|cx| cx.new(|_| ImageThumbnailCache::new()));

        let cases = [
            (&png, 256_i32, 128_i32, "PNG 640x320 -> 256x128"),
            (&jpg, 128_i32, 256_i32, "JPEG 512x1024 -> 128x256"),
            (&webp, 256_i32, 128_i32, "WebP 400x200 -> 256x128"),
            (&small, 96_i32, 48_i32, "Small PNG stays 96x48"),
        ];

        for (path, _, _, label) in cases {
            let initial = cx.update(|cx| {
                cache.update(cx, |c, cx| c.request_thumbnail(path, cx))
            });
            assert!(initial.is_loading(), "{label}: first request must load");
        }

        cx.run_until_parked();

        for (path, expected_w, expected_h, label) in cases {
            let settled = cx.update(|cx| {
                cache.update(cx, |c, cx| c.request_thumbnail(path, cx))
            });
            match settled {
                ThumbnailState::Ready(img) => {
                    let size = img.size(0);
                    assert_eq!(
                        i32::from(size.width),
                        expected_w,
                        "{label}: width"
                    );
                    assert_eq!(
                        i32::from(size.height),
                        expected_h,
                        "{label}: height"
                    );
                    assert!(
                        i32::from(size.width).max(i32::from(size.height))
                            <= MAX_THUMBNAIL_EDGE_PX as i32,
                        "{label}: long edge must stay <= 256px"
                    );
                }
                other => panic!("{label}: expected Ready, got {other:?}"),
            }
            let stamp = cx.read_entity(&cache, |c, _| c.stamp_for(path));
            assert!(
                stamp.is_some_and(|(_, bytes)| bytes > 0),
                "{label}: background worker must record file stamp metadata"
            );
        }

        // Windows extended-length canonical disk path `\\?\C:\...` must not be
        // rejected lexically and must share the same canonical cache entry.
        #[cfg(windows)]
        {
            let verbatim = PathBuf::from(format!(r"\\?\{}", png.display()));
            assert!(
                !crate::ports::has_unc_or_device_prefix(
                    &verbatim.to_string_lossy()
                ),
                "extended-length disk path must pass lexical prefix check"
            );
            let hit = cx.update(|cx| {
                cache.update(cx, |c, cx| c.request_thumbnail(&verbatim, cx))
            });
            assert!(
                hit.is_ready(),
                "verbatim disk path must hit existing canonical thumbnail entry"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn evicts_least_recently_used_entry_at_capacity_and_tracks_drops(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = temp_media_dir("lru");
        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let c = dir.join("c.png");
        write_solid_image(&a, 64, 64, ImageFormat::Png);
        write_solid_image(&b, 64, 64, ImageFormat::Png);
        write_solid_image(&c, 64, 64, ImageFormat::Png);

        let cache =
            cx.update(|cx| cx.new(|_| ImageThumbnailCache::with_capacity(2)));

        // Load A and B into the 2-slot cache.
        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                assert!(m.request_thumbnail(&a, cx).is_loading());
                assert!(m.request_thumbnail(&b, cx).is_loading());
            });
        });
        cx.run_until_parked();

        // Touch A so B becomes the least-recently-used slot, then load C.
        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                assert!(m.request_thumbnail(&a, cx).is_ready());
                assert!(m.request_thumbnail(&c, cx).is_loading());
            });
        });
        cx.run_until_parked();

        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                assert_eq!(m.cached_len(), 2);
                assert_eq!(
                    m.pending_drop_count(),
                    1,
                    "evicted RenderImage must be queued for GPU drop"
                );
                assert!(m.request_thumbnail(&a, cx).is_ready());
                assert!(m.request_thumbnail(&c, cx).is_ready());
                // B was evicted, so asking for B restarts Loading.
                assert!(m.request_thumbnail(&b, cx).is_loading());
            });
        });
        cx.run_until_parked();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unc_and_device_prefix_matrix_allows_verbatim_disk_and_blocks_hostile() {
        assert!(!crate::ports::has_unc_or_device_prefix(r"\\?\C:\a.png"));
        assert!(!crate::ports::has_unc_or_device_prefix(
            r"\\?\D:\dir\pic.png"
        ));
        assert!(!crate::ports::has_unc_or_device_prefix("/tmp/pic.png"));
        assert!(!crate::ports::has_unc_or_device_prefix(r"C:\tmp\pic.png"));

        for hostile in [
            r"\\server\share\a.png",
            "//server/share/a.png",
            r"\\?\UNC\server\share\a.png",
            r"\\?\unc\server\share\a.png",
            "//?/UNC/server/share/a.png",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\a.png",
            r"\\.\PhysicalDrive0",
            r"\??\C:\a.png",
            "/??/C:/a.png",
        ] {
            assert!(
                crate::ports::has_unc_or_device_prefix(hostile),
                "hostile prefix must fail closed: {hostile}"
            );
        }
    }

    #[gpui::test]
    fn rejects_hostile_paths_and_memoizes_background_failures_without_ui_io(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = temp_media_dir("hostile");
        let real_dir = dir.join("real");
        std::fs::create_dir_all(&real_dir).expect("create real dir");
        let valid_png = real_dir.join("ok.png");
        write_solid_image(&valid_png, 80, 60, ImageFormat::Png);

        let corrupt_png = dir.join("corrupt.png");
        std::fs::write(&corrupt_png, b"definitely not valid image bytes")
            .expect("write corrupt png");
        let empty_png = dir.join("empty.png");
        std::fs::write(&empty_png, b"").expect("write empty png");
        let missing = dir.join("does-not-exist.png");

        let cache = cx.update(|cx| cx.new(|_| ImageThumbnailCache::new()));

        // Lexical hostile paths fail closed synchronously with ZERO background
        // tasks (`in_flight == 0`).
        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                for bad in [
                    "relative/pic.png",
                    r"\\server\share\a.png",
                    "//server/share/a.png",
                    r"\\?\UNC\server\share\a.png",
                    r"\\.\PhysicalDrive0",
                    r"\??\C:\a.png",
                    "/??/C:/a.png",
                    "https://example.com/a.png",
                ] {
                    assert!(
                        m.request_thumbnail(Path::new(bad), cx)
                            .is_unavailable(),
                        "lexical hostile path must fail closed immediately: {bad}"
                    );
                }
                assert_eq!(m.in_flight_len(), 0);
            });
        });

        // Filesystem-checked failures (missing, directory, 0-byte, corrupt)
        // never touch disk on the UI thread (return Loading first), fail closed
        // on the background worker, and memoize Unavailable without re-spawning.
        let fs_hostile = [&missing, &real_dir, &empty_png, &corrupt_png];
        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                for path in fs_hostile {
                    assert!(
                        m.request_thumbnail(path, cx).is_loading(),
                        "UI thread must defer filesystem check to background: {path:?}"
                    );
                }
            });
        });
        cx.run_until_parked();

        cx.update(|cx| {
            cache.update(cx, |m, cx| {
                for path in fs_hostile {
                    assert!(
                        m.request_thumbnail(path, cx).is_unavailable(),
                        "background check must fail closed: {path:?}"
                    );
                }
                assert_eq!(
                    m.in_flight_len(),
                    0,
                    "memoized failures must never re-spawn background tasks"
                );
            });
        });

        // Leaf NTFS junction & leaf file symlinks fail closed off-thread and
        // memoize Unavailable.
        #[cfg(windows)]
        {
            let junction_dir = dir.join("linked-dir");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_dir.to_string_lossy(),
                    &real_dir.to_string_lossy(),
                ])
                .status()
                .expect("create junction");
            assert!(status.success(), "mklink /J must succeed");
            cx.update(|cx| {
                cache.update(cx, |m, cx| {
                    assert!(
                        m.request_thumbnail(&junction_dir, cx).is_loading()
                    );
                });
            });
            cx.run_until_parked();
            cx.update(|cx| {
                cache.update(cx, |m, cx| {
                    assert!(
                        m.request_thumbnail(&junction_dir, cx).is_unavailable(),
                        "leaf NTFS junction must fail closed"
                    );
                    assert_eq!(m.in_flight_len(), 0);
                });
            });
            let file_link = dir.join("sym.png");
            if std::os::windows::fs::symlink_file(&valid_png, &file_link)
                .is_ok()
            {
                cx.update(|cx| {
                    cache.update(cx, |m, cx| {
                        assert!(
                            m.request_thumbnail(&file_link, cx).is_loading()
                        );
                    });
                });
                cx.run_until_parked();
                cx.update(|cx| {
                    cache.update(cx, |m, cx| {
                        assert!(
                            m.request_thumbnail(&file_link, cx)
                                .is_unavailable(),
                            "leaf file symlink must fail closed"
                        );
                        assert_eq!(m.in_flight_len(), 0);
                    });
                });
                let _ = std::fs::remove_file(&file_link);
            }
            let _ = std::fs::remove_dir(&junction_dir);
        }
        #[cfg(unix)]
        {
            let link = dir.join("sym.png");
            std::os::unix::fs::symlink(&valid_png, &link)
                .expect("create symlink");
            cx.update(|cx| {
                cache.update(cx, |m, cx| {
                    assert!(m.request_thumbnail(&link, cx).is_loading());
                });
            });
            cx.run_until_parked();
            cx.update(|cx| {
                cache.update(cx, |m, cx| {
                    assert!(
                        m.request_thumbnail(&link, cx).is_unavailable(),
                        "symlink image must fail closed"
                    );
                    assert_eq!(m.in_flight_len(), 0);
                });
            });
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
