//! Bounded async LRU image thumbnail cache (`<= 48` entries, `<= 256px`).
//!
//! `request_thumbnail` is zero-syscall on the UI thread; validation, safe
//! opening, and `image = "0.25"` decode/resize run off-thread with memoized
//! failure caching.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::sync::Arc;

use gpui::{App, Context, RenderImage, Window};
use image::imageops::FilterType;
use image::{Frame, ImageDecoder as _, ImageReader, Limits, RgbaImage};

pub const MAX_THUMBNAIL_CACHE_ENTRIES: usize = 48;
pub const MAX_THUMBNAIL_EDGE_PX: u32 = 256;

const MAX_SOURCE_IMAGE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_DECODE_SIDE: u32 = 16_384;
const MAX_DECODE_PIXELS: u64 = 64_000_000;
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum ThumbnailState {
    Loading,
    Ready(Arc<RenderImage>),
    Placeholder,
    Unavailable,
}

impl ThumbnailState {
    #[must_use]
    pub const fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }
}

#[must_use]
pub fn is_image_attachment(att: &flowy_agent::AttachmentReference) -> bool {
    let is_img = |s: &str| {
        flowy_studio_ports::file_kind::from_path(s)
            == Some(flowy_studio_ports::file_kind::FileKind::Image)
    };
    att.mime.starts_with("image/")
        || is_img(&att.display_name)
        || is_img(&att.path.to_string_lossy())
}

#[must_use]
pub fn supports_raster_thumbnail(path: &Path, mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/webp")
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                ["png", "jpg", "jpeg", "webp"]
                    .iter()
                    .any(|k| ext.eq_ignore_ascii_case(k))
            })
}

#[derive(Clone)]
struct CachedEntry {
    image: Option<Arc<RenderImage>>,
    last_used_tick: u64,
}

pub struct ImageThumbnailCache {
    max_entries: usize,
    tick: u64,
    entries: HashMap<String, CachedEntry>,
    in_flight: HashSet<String>,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl std::fmt::Debug for ImageThumbnailCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageThumbnailCache")
            .field("max_entries", &self.max_entries)
            .field("entries", &self.entries.len())
            .field("in_flight", &self.in_flight.len())
            .finish_non_exhaustive()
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

    pub fn drain_evicted_images(&mut self, window: &mut Window, cx: &mut App) {
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    pub fn request_thumbnail(
        &mut self,
        path: &Path,
        cx: &Context<'_, Self>,
    ) -> ThumbnailState {
        let Some(key) = lexical_cache_key(path) else {
            return ThumbnailState::Unavailable;
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            self.tick = self.tick.wrapping_add(1);
            entry.last_used_tick = self.tick;
            return entry
                .image
                .as_ref()
                .map_or(ThumbnailState::Unavailable, |img| {
                    ThumbnailState::Ready(img.clone())
                });
        }
        if !self.in_flight.insert(key.clone()) {
            return ThumbnailState::Loading;
        }
        let target = path.to_path_buf();
        let job = cx
            .background_executor()
            .spawn(async move { decode_thumbnail_blocking(&target) });
        cx.spawn(async move |weak, cx| {
            let decoded = job.await;
            let _ = weak.update(cx, |c, cx| c.finish_load(key, decoded, cx));
        })
        .detach();
        ThumbnailState::Loading
    }

    fn finish_load(
        &mut self,
        key: String,
        image: Option<Arc<RenderImage>>,
        cx: &mut Context<'_, Self>,
    ) {
        self.in_flight.remove(&key);
        self.tick = self.tick.wrapping_add(1);
        let entry = CachedEntry {
            image,
            last_used_tick: self.tick,
        };
        if let Some(prev) =
            self.entries.insert(key, entry).and_then(|e| e.image)
        {
            self.pending_drops.push(prev);
        }
        while self.entries.len() > self.max_entries {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used_tick)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(img) =
                self.entries.remove(&oldest).and_then(|e| e.image)
            {
                self.pending_drops.push(img);
            }
        }
        cx.notify();
    }
}

fn lexical_cache_key(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.contains("://")
        || flowy_studio_ports::has_unc_or_device_prefix(&raw)
        || !path.is_absolute()
    {
        return None;
    }
    let key = flowy_studio_ports::canonical_path_key(&raw);
    (!key.is_empty()).then_some(key)
}

fn decode_thumbnail_blocking(path: &Path) -> Option<Arc<RenderImage>> {
    if flowy_studio_ports::has_unc_or_device_prefix(&path.to_string_lossy()) {
        return None;
    }
    let (_, file, meta) =
        flowy_studio_ports::open_safe_local_regular_file(path).ok()?;
    let byte_len = meta.len();
    if byte_len == 0 || byte_len > MAX_SOURCE_IMAGE_BYTES {
        return None;
    }
    let mut bytes =
        Vec::with_capacity((byte_len as usize).min(4 * 1024 * 1024));
    file.take(MAX_SOURCE_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_SOURCE_IMAGE_BYTES {
        return None;
    }
    decode_thumbnail_bytes(&bytes)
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
    let orient = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orient);
    if img.width() > MAX_THUMBNAIL_EDGE_PX
        || img.height() > MAX_THUMBNAIL_EDGE_PX
    {
        img = img.resize(
            MAX_THUMBNAIL_EDGE_PX,
            MAX_THUMBNAIL_EDGE_PX,
            FilterType::Triangle,
        );
    }
    let mut bgra: RgbaImage = img.into_rgba8();
    for px in bgra.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(bgra)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Entity};
    use image::{ImageFormat, Rgba};
    use std::path::PathBuf;
    fn temp_media_dir(tag: &str) -> PathBuf {
        let raw = crate::test_support::temp_test_path(&format!("m-{tag}"));
        std::fs::create_dir_all(&raw).expect("mkdir");
        flowy_studio_ports::resolve_safe_local_dir(&raw)
            .expect("canon temp dir")
    }

    fn write_img(path: &Path, w: u32, h: u32, fmt: ImageFormat) {
        let img = RgbaImage::from_pixel(w, h, Rgba([220, 80, 40, 255]));
        if fmt == ImageFormat::Jpeg {
            image::DynamicImage::ImageRgba8(img)
                .to_rgb8()
                .save_with_format(path, fmt)
                .expect("jpg");
        } else {
            img.save_with_format(path, fmt).expect("img");
        }
    }

    fn req(
        cx: &gpui::TestAppContext,
        cache: &Entity<ImageThumbnailCache>,
        p: &Path,
    ) -> ThumbnailState {
        cx.update(|cx| cache.update(cx, |m, cx| m.request_thumbnail(p, cx)))
    }

    fn assert_bg_fail(
        cx: &gpui::TestAppContext,
        cache: &Entity<ImageThumbnailCache>,
        paths: &[&Path],
    ) {
        for p in paths {
            assert!(
                matches!(req(cx, cache, p), ThumbnailState::Loading),
                "{p:?}"
            );
        }
        cx.run_until_parked();
        for p in paths {
            assert!(req(cx, cache, p).is_unavailable(), "{p:?}");
        }
        cx.read_entity(cache, |m, _| assert!(m.in_flight.is_empty()));
    }

    #[gpui::test]
    fn decodes_png_jpeg_webp_and_downscales_preserving_aspect_ratio(
        cx: &gpui::TestAppContext,
    ) {
        let dir = temp_media_dir("formats");
        let cases = [
            (dir.join("l.png"), 640, 320, 256, 128, ImageFormat::Png),
            (dir.join("p.jpg"), 512, 1024, 128, 256, ImageFormat::Jpeg),
            (dir.join("w.webp"), 400, 200, 256, 128, ImageFormat::WebP),
            (dir.join("s.png"), 96, 48, 96, 48, ImageFormat::Png),
        ];
        let cache = cx.update(|cx| cx.new(|_| ImageThumbnailCache::new()));
        for (p, sw, sh, _, _, fmt) in &cases {
            write_img(p, *sw, *sh, *fmt);
            assert!(matches!(req(cx, &cache, p), ThumbnailState::Loading));
        }
        cx.run_until_parked();
        for (p, _, _, ew, eh, _) in &cases {
            let ThumbnailState::Ready(img) = req(cx, &cache, p) else {
                panic!("Ready {p:?}");
            };
            let s = img.size(0);
            assert_eq!((i32::from(s.width), i32::from(s.height)), (*ew, *eh));
            assert!(
                i32::from(s.width).max(i32::from(s.height))
                    <= MAX_THUMBNAIL_EDGE_PX.cast_signed()
            );
        }
        #[cfg(windows)]
        {
            let v = PathBuf::from(format!(r"\\?\{}", cases[0].0.display()));
            assert!(!flowy_studio_ports::has_unc_or_device_prefix(
                &v.to_string_lossy()
            ));
            assert!(matches!(req(cx, &cache, &v), ThumbnailState::Ready(_)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn evicts_least_recently_used_entry_at_capacity_and_tracks_drops(
        cx: &gpui::TestAppContext,
    ) {
        let dir = temp_media_dir("lru");
        let [a, b, c] = ["a.png", "b.png", "c.png"].map(|f| dir.join(f));
        for p in [&a, &b, &c] {
            write_img(p, 64, 64, ImageFormat::Png);
        }
        let cache =
            cx.update(|cx| cx.new(|_| ImageThumbnailCache::with_capacity(2)));
        for p in [&a, &b] {
            assert!(matches!(req(cx, &cache, p), ThumbnailState::Loading));
        }
        cx.run_until_parked();
        assert!(matches!(req(cx, &cache, &a), ThumbnailState::Ready(_)));
        assert!(matches!(req(cx, &cache, &c), ThumbnailState::Loading));
        cx.run_until_parked();
        cx.read_entity(&cache, |m, _| {
            assert_eq!((m.entries.len(), m.pending_drops.len()), (2, 1));
        });
        assert!(matches!(req(cx, &cache, &a), ThumbnailState::Ready(_)));
        assert!(matches!(req(cx, &cache, &c), ThumbnailState::Ready(_)));
        assert!(matches!(req(cx, &cache, &b), ThumbnailState::Loading));
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn rejects_hostile_paths_and_memoizes_background_failures_without_ui_io(
        cx: &gpui::TestAppContext,
    ) {
        for ok in [
            r"\\?\C:\a.png",
            r"\\?\D:\d\p.png",
            "/tmp/p.png",
            r"C:\p.png",
        ] {
            assert!(!flowy_studio_ports::has_unc_or_device_prefix(ok), "{ok}");
        }
        let dir = temp_media_dir("hostile");
        let real = dir.join("real");
        std::fs::create_dir_all(&real).expect("real");
        let valid = real.join("ok.png");
        write_img(&valid, 80, 60, ImageFormat::Png);
        let [corrupt, empty, missing] =
            ["c.png", "e.png", "m.png"].map(|f| dir.join(f));
        std::fs::write(&corrupt, b"bad").expect("corrupt");
        std::fs::write(&empty, b"").expect("empty");

        let cache = cx.update(|cx| cx.new(|_| ImageThumbnailCache::new()));
        for bad in [
            "relative/pic.png",
            r"\\server\share\a.png",
            "//server/share/a.png",
            r"\\?\UNC\server\share\a.png",
            r"\\?\unc\server\share\a.png",
            "//?/UNC/server/share/a.png",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\a.png",
            r"\\.\PhysicalDrive0",
            r"\??\C:\a.png",
            "/??/C:/a.png",
            "https://example.com/a.png",
        ] {
            assert!(req(cx, &cache, Path::new(bad)).is_unavailable(), "{bad}");
        }
        cx.read_entity(&cache, |m, _| assert!(m.in_flight.is_empty()));
        assert_bg_fail(cx, &cache, &[&missing, &real, &empty, &corrupt]);

        #[cfg(windows)]
        {
            let junc = dir.join("j");
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([&junc, &real])
                    .status()
                    .expect("mklink")
                    .success()
            );
            assert_bg_fail(cx, &cache, &[&junc]);
            let sym = dir.join("sym.png");
            if std::os::windows::fs::symlink_file(&valid, &sym).is_ok() {
                assert_bg_fail(cx, &cache, &[&sym]);
                let _ = std::fs::remove_file(&sym);
            }
            let _ = std::fs::remove_dir(&junc);
        }
        #[cfg(unix)]
        {
            let sym = dir.join("sym.png");
            std::os::unix::fs::symlink(&valid, &sym).expect("symlink");
            assert_bg_fail(cx, &cache, &[&sym]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
