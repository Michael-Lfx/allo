//! Self-contained modal backdrop blur capture, fast separable box blur, and
//! window-scoped GPUI image cache.
//!
//! `gpui-pre =0.3.14` does not provide native element-level `backdrop-filter`.
//! On Windows, this module captures the live window client pixels with
//! `PrintWindow(PW_RENDERFULLCONTENT)` in native top-down 32bpp BGRA order,
//! downsamples directly from the DIB ROI to half logical resolution, applies
//! a row-major 3-pass separable box blur with clamped edge sampling
//! (approximating a crisp ~5px Manus-style frosted Gaussian blur with zero dark
//! border halos), and hands the result to GPUI as a single
//! `Arc<gpui::RenderImage>`.
//!
//! All failures — headless `TestWindow`, non-Windows platforms, hidden or
//! minimized windows, failed `DwmFlush` / `GdiFlush`, zero/blank captures, or
//! window/theme changes — degrade cleanly to `None` so `modal_layer` falls
//! back to solid [`crate::ResolvedTheme::scrim`].

use gpui::{App, RenderImage, Window};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::sync::Arc;
use std::time::Instant;

/// Minimum blurred image dimension along each axis (in pixels) for non-trivial
/// client captures.
const MIN_BLUR_DIMENSION: u32 = 16;

/// Base downsample factor at 1.0x DPI (`1/2` logical resolution).
const BASE_DOWNSAMPLE_FACTOR: f32 = 2.0;

/// Separable box-blur radius at half logical resolution (`3` passes at radius
/// `2` produce `sigma = sqrt(3 * (5^2 - 1) / 12) = sqrt(6) ≈ 2.45` half-res px
/// ≈ `4.9px` logical Gaussian blur, matching Manus's crisp frosted silhouettes).
const BLUR_RADIUS: usize = 2;

/// Hard upper bound on separable blur radius so `(radius * 2 + 1)` and pixel
/// accumulators never truncate or overflow `u32`.
const MAX_BLUR_RADIUS: usize = 256;

/// Number of separable H+V box-blur passes (`3` passes closely approximate a
/// smooth Gaussian kernel).
const BLUR_PASSES: usize = 3;

/// Grid resolution along each axis for fail-closed blank/black frame checks
/// (`4x4 = 16` evenly spaced interior samples).
const BLANK_SAMPLE_GRID: usize = 4;

/// Physical client-area pixel dimensions `(width, height)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientPixelSize {
    pub width: u32,
    pub height: u32,
}

/// Captured blurred backdrop entry along with the window geometry and theme
/// polarity it was built for.
#[derive(Clone, Debug)]
struct CachedBackdrop {
    image: Arc<RenderImage>,
    client_size: ClientPixelSize,
    dark: bool,
}

/// Window-scoped cache managing the current modal backdrop blur snapshot,
/// generation-guarded delayed clean-frame capture for popup-to-modal
/// transitions, and deterministic GPU atlas texture release via
/// [`App::drop_image`].
#[derive(Debug, Default)]
pub struct BackdropBlurCache {
    cached: Option<CachedBackdrop>,
    pending_clean_capture: bool,
    capture_generation: u64,
}

impl BackdropBlurCache {
    /// Creates an empty cache with no retained GPU texture.
    pub const fn new() -> Self {
        Self {
            cached: None,
            pending_clean_capture: false,
            capture_generation: 0,
        }
    }

    /// Returns whether a popup-to-modal transition is currently waiting one
    /// clean frame before capturing the background.
    pub const fn is_capture_pending(&self) -> bool {
        self.pending_clean_capture
    }

    /// Returns whether `expected_gen` still matches the active pending capture.
    pub const fn is_pending_generation(&self, expected_gen: u64) -> bool {
        self.pending_clean_capture && self.capture_generation == expected_gen
    }

    /// Drops any prior cached snapshot, starts a new pending capture, and
    /// returns the generation token that must match on completion.
    pub fn begin_pending_capture(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> u64 {
        self.drop_cached_image(window, cx);
        self.capture_generation = self.capture_generation.wrapping_add(1);
        self.pending_clean_capture = true;
        self.capture_generation
    }

    /// Completes a previously scheduled pending capture if `expected_gen`
    /// still matches the active generation.
    pub fn complete_pending_capture(
        &mut self,
        expected_gen: u64,
        dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !self.is_pending_generation(expected_gen) {
            return false;
        }
        self.capture_now(dark, true, window, cx)
    }

    /// Returns the active blurred snapshot if it matches `dark` and no
    /// clean-frame capture is currently pending.
    pub fn snapshot_for_theme(&self, dark: bool) -> Option<Arc<RenderImage>> {
        if self.pending_clean_capture {
            return None;
        }
        self.cached
            .as_ref()
            .filter(|entry| entry.dark == dark)
            .map(|entry| Arc::clone(&entry.image))
    }

    fn is_valid_for(
        &self,
        client_size: Option<ClientPixelSize>,
        dark: bool,
    ) -> bool {
        self.cached.as_ref().is_some_and(|entry| {
            entry.dark == dark && client_size == Some(entry.client_size)
        })
    }

    /// Stores a newly built snapshot, invalidating any earlier pending capture
    /// generation and releasing any previous texture from the GPU atlas.
    pub fn store(
        &mut self,
        image: Arc<RenderImage>,
        client_size: ClientPixelSize,
        dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.drop_cached_image(window, cx);
        self.capture_generation = self.capture_generation.wrapping_add(1);
        self.pending_clean_capture = false;
        self.cached = Some(CachedBackdrop {
            image,
            client_size,
            dark,
        });
    }

    /// Captures and blurs the current window client area into the cache.
    ///
    /// Pass `wait_for_dwm_flush = true` after presenting a clean frame that
    /// dismissed a popup so DWM latches the newly presented `DirectComposition`
    /// swapchain frame before `PrintWindow` reads it.
    ///
    /// On failure (headless `TestWindow`, non-Windows platform, failed
    /// `DwmFlush` / `GdiFlush`, or blank/black frame), clears the cache so the
    /// caller degrades to solid `theme.scrim()`.
    pub fn capture_now(
        &mut self,
        dark: bool,
        wait_for_dwm_flush: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.capture_generation = self.capture_generation.wrapping_add(1);
        self.pending_clean_capture = false;
        if let Some((image, client_size)) =
            capture_blurred_backdrop_with_options(window, wait_for_dwm_flush)
        {
            self.store(image, client_size, dark, window, cx);
            true
        } else {
            self.drop_cached_image(window, cx);
            false
        }
    }

    /// Invalidates and releases the cached GPU texture if the window client
    /// dimensions or theme polarity changed while a modal remained open.
    pub fn invalidate_if_stale(
        &mut self,
        dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.cached.is_none() {
            return false;
        }
        let current_size = window_client_size(window);
        if self.is_valid_for(current_size, dark) {
            return false;
        }
        self.drop_cached_image(window, cx);
        true
    }

    /// Releases any cached GPU texture and cancels any pending capture
    /// generation.
    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.capture_generation = self.capture_generation.wrapping_add(1);
        self.pending_clean_capture = false;
        self.drop_cached_image(window, cx);
    }

    fn drop_cached_image(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(previous) = self.cached.take() {
            cx.drop_image(previous.image, Some(window));
        }
    }
}

/// Returns `true` when `window` exposes a native platform handle for backdrop
/// capture.
///
/// Always returns `false` in headless `#[gpui::test]` windows and on platforms
/// without a native capture implementation.
pub fn supports_backdrop_capture(window: &Window) -> bool {
    platform::supports_capture(window)
}

/// Queries the current physical client pixel dimensions of `window` directly
/// from the OS window (avoids stale GPUI `viewport_size()` after resize).
fn window_client_size(window: &Window) -> Option<ClientPixelSize> {
    platform::client_size(window)
}

/// Captures and blurs the live client pixels of `window` directly from the OS
/// DIB ROI into a GPU image.
fn capture_blurred_backdrop_with_options(
    window: &Window,
    wait_for_dwm_flush: bool,
) -> Option<(Arc<RenderImage>, ClientPixelSize)> {
    let total_start = Instant::now();
    let flush_ms = if wait_for_dwm_flush {
        let flush_start = Instant::now();
        if !platform::flush_dwm_composition() {
            log::debug!(
                "backdrop_blur: DwmFlush failed, falling back to solid scrim"
            );
            return None;
        }
        flush_start.elapsed().as_secs_f64() * 1_000.0
    } else {
        0.0
    };

    let scale_factor = window.scale_factor();
    let capture_start = Instant::now();
    let mut capture_ms = 0.0;
    let mut blur_ms = 0.0;
    let mut captured_size = None;
    let mut blur_dims = (0u32, 0u32);

    let blurred_pixels = platform::with_captured_window_roi(
        window,
        |dib_src, stride_bytes, off_x, off_y, size| {
            capture_ms = capture_start.elapsed().as_secs_f64() * 1_000.0;
            captured_size = Some(size);

            if is_blank_or_black_bgra_roi(
                dib_src,
                stride_bytes,
                off_x,
                off_y,
                size.width,
                size.height,
            ) {
                log::debug!(
                    "backdrop_blur: rejected blank/black frame ({}x{}, capture={:.2}ms)",
                    size.width,
                    size.height,
                    capture_ms
                );
                return None;
            }

            let blur_start = Instant::now();
            let (blur_w, blur_h) =
                target_blur_dimensions(size.width, size.height, scale_factor);
            blur_dims = (blur_w, blur_h);
            let workers =
                std::thread::available_parallelism().map_or(1, usize::from);
            let downsampled = blur_roi(
                dib_src,
                stride_bytes,
                (off_x, off_y),
                size,
                (blur_w, blur_h),
                workers,
            )?;
            blur_ms = blur_start.elapsed().as_secs_f64() * 1_000.0;
            Some(downsampled)
        },
    )?;

    let size = captured_size?;
    let (blur_w, blur_h) = blur_dims;
    let image = build_render_image(blur_w, blur_h, blurred_pixels)?;
    let total_ms = total_start.elapsed().as_secs_f64() * 1_000.0;
    let mode = if wait_for_dwm_flush {
        "delayed-after-popup"
    } else {
        "immediate"
    };
    let level = if std::env::var_os("FLOWY_BLUR_DEBUG").is_some() {
        log::Level::Info
    } else {
        log::Level::Debug
    };
    log::log!(
        level,
        "backdrop_blur: mode={mode} captured {}x{} -> blur {}x{} (scale={:.2}, dwm_flush={:.2}ms, capture={:.2}ms, blur={:.2}ms, total={:.2}ms)",
        size.width,
        size.height,
        blur_w,
        blur_h,
        scale_factor,
        flush_ms,
        capture_ms,
        blur_ms,
        total_ms,
    );

    Some((image, size))
}

/// Computes half logical-resolution blur dimensions from physical client
/// dimensions and DPI `scale_factor`, floored at `16px` (or the source size
/// for tiny surfaces).
fn target_blur_dimensions(
    src_w: u32,
    src_h: u32,
    scale_factor: f32,
) -> (u32, u32) {
    let safe_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor.max(1.0)
    } else {
        1.0
    };
    let divisor = BASE_DOWNSAMPLE_FACTOR * safe_scale;
    let map_axis = |src: u32| -> u32 {
        if src == 0 {
            return 0;
        }
        let scaled = ((src as f32) / divisor).floor() as u32;
        if src <= MIN_BLUR_DIMENSION {
            src
        } else {
            scaled.max(MIN_BLUR_DIMENSION).min(src)
        }
    };
    (map_axis(src_w), map_axis(src_h))
}

fn validate_roi_bounds(
    buf_len: usize,
    stride_bytes: usize,
    off_x: usize,
    off_y: usize,
    width: u32,
    height: u32,
) -> Option<(usize, usize)> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    let end_x_bytes = off_x.checked_add(w)?.checked_mul(4)?;
    if stride_bytes < end_x_bytes {
        return None;
    }
    let last_row = off_y.checked_add(h - 1)?;
    let required = last_row
        .checked_mul(stride_bytes)?
        .checked_add(end_x_bytes)?;
    if buf_len < required {
        return None;
    }
    Some((w, h))
}

/// Fail-closed blank/black check on a strided BGRA ROI: samples a
/// `BLANK_SAMPLE_GRID x BLANK_SAMPLE_GRID` interior grid across `(width,
/// height)` and returns `true` when the ROI is invalid or every sampled pixel
/// has `B == 0 && G == 0 && R == 0`.
fn is_blank_or_black_bgra_roi(
    bgra: &[u8],
    stride_bytes: usize,
    off_x: usize,
    off_y: usize,
    width: u32,
    height: u32,
) -> bool {
    let Some((w, h)) = validate_roi_bounds(
        bgra.len(),
        stride_bytes,
        off_x,
        off_y,
        width,
        height,
    ) else {
        return true;
    };

    let denom = BLANK_SAMPLE_GRID * 2;
    for gy in 0..BLANK_SAMPLE_GRID {
        let y = off_y + ((gy * 2 + 1) * h / denom).min(h - 1);
        let row_offset = y * stride_bytes;
        for gx in 0..BLANK_SAMPLE_GRID {
            let x = off_x + ((gx * 2 + 1) * w / denom).min(w - 1);
            let idx = row_offset + x * 4;
            if bgra[idx] > 0 || bgra[idx + 1] > 0 || bgra[idx + 2] > 0 {
                return false;
            }
        }
    }
    true
}

/// Fail-closed blank/black check for tightly packed BGRA frames.
#[cfg(test)]
fn is_blank_or_black_bgra(bgra: &[u8], width: u32, height: u32) -> bool {
    let Some(stride) =
        usize::try_from(width).ok().and_then(|w| w.checked_mul(4))
    else {
        return true;
    };
    is_blank_or_black_bgra_roi(bgra, stride, 0, 0, width, height)
}

// Each vertical pass reads BLUR_RADIUS adjacent rows. Include all three
// passes' input on both sides of a band, then discard the overlap. Sampling
// uses global output coordinates even at fractional DPI.
fn blur_roi(
    src: &[u8],
    stride: usize,
    origin: (usize, usize),
    size: ClientPixelSize,
    target: (u32, u32),
    workers: usize,
) -> Option<Vec<u8>> {
    let (w, h) = target;
    let height = h as usize;
    let pitch = (w as usize).checked_mul(4)?;
    let bytes = pitch.checked_mul(height)?;
    let bands = workers
        .min(bytes / (256 * 1024))
        .min(height / 64)
        .clamp(1, 6);
    let render = |rows: std::ops::Range<usize>| {
        let mut pixels =
            sample_rows(src, stride, origin, size, target, rows.clone())?;
        box_blur_3pass_bgra(
            &mut pixels,
            w,
            u32::try_from(rows.len()).ok()?,
            BLUR_RADIUS,
        );
        Some(pixels)
    };
    if bands == 1 {
        return render(0..height);
    }
    let mut output = vec![0; bytes];
    let band_height = height.div_ceil(bands);
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for (index, dest) in output.chunks_mut(band_height * pitch).enumerate()
        {
            let start = index * band_height;
            let overlap = BLUR_PASSES * BLUR_RADIUS;
            let first = start.saturating_sub(overlap);
            let last = (start + dest.len() / pitch + overlap).min(height);
            let mut fill = move || {
                let pixels = render(first..last)?;
                let offset = (start - first) * pitch;
                dest.copy_from_slice(&pixels[offset..offset + dest.len()]);
                Some(())
            };
            if index + 1 == bands {
                fill()?;
            } else {
                jobs.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, fill)
                        .ok()?,
                );
            }
        }
        for job in jobs {
            job.join().ok()??;
        }
        Some(())
    })?;
    Some(output)
}

/// Box-downsamples a strided BGRA ROI `(off_x, off_y, src_w, src_h)` to tightly
/// packed `(dst_w, dst_h)` using `u64` exact area averaging and forces output
/// alpha to `255`.
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "strided BGRA ROI downsample keeps explicit geometry parameters without a wrapper struct"
)]
fn downsample_bgra_roi(
    src: &[u8],
    stride_bytes: usize,
    off_x: usize,
    off_y: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    sample_rows(
        src,
        stride_bytes,
        (off_x, off_y),
        ClientPixelSize {
            width: src_w,
            height: src_h,
        },
        (dst_w, dst_h),
        0..dst_h as usize,
    )
}

fn sample_rows(
    src: &[u8],
    stride_bytes: usize,
    (off_x, off_y): (usize, usize),
    size: ClientPixelSize,
    (dst_w, dst_h): (u32, u32),
    rows: std::ops::Range<usize>,
) -> Option<Vec<u8>> {
    let (sw, sh) = validate_roi_bounds(
        src.len(),
        stride_bytes,
        off_x,
        off_y,
        size.width,
        size.height,
    )?;
    let dw = usize::try_from(dst_w).ok()?;
    let dh = usize::try_from(dst_h).ok()?;
    if dw == 0 || dh == 0 || rows.end > dh {
        return None;
    }

    let mut out = vec![0u8; dw.checked_mul(rows.len())?.checked_mul(4)?];
    for (local_y, dy) in rows.enumerate() {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut sum_b = 0u64;
            let mut sum_g = 0u64;
            let mut sum_r = 0u64;
            let mut count = 0u64;
            for y in y0..y1 {
                let row = (off_y + y) * stride_bytes + off_x * 4;
                for x in x0..x1 {
                    let idx = row + x * 4;
                    sum_b += u64::from(src[idx]);
                    sum_g += u64::from(src[idx + 1]);
                    sum_r += u64::from(src[idx + 2]);
                    count += 1;
                }
            }
            let half = count / 2;
            let out_idx = (local_y * dw + dx) * 4;
            out[out_idx] = ((sum_b + half) / count) as u8;
            out[out_idx + 1] = ((sum_g + half) / count) as u8;
            out[out_idx + 2] = ((sum_r + half) / count) as u8;
            out[out_idx + 3] = 255;
        }
    }
    Some(out)
}

/// Box-downsamples a tightly packed BGRA buffer from `(src_w, src_h)` to
/// `(dst_w, dst_h)` using `u64` exact area averaging and forces output alpha to
/// `255`.
#[cfg(test)]
fn downsample_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    let stride = usize::try_from(src_w).ok()?.checked_mul(4)?;
    downsample_bgra_roi(src, stride, 0, 0, src_w, src_h, dst_w, dst_h)
}

/// Runs a 3-pass separable horizontal + vertical box blur in-place on a BGRA
/// buffer with clamped edge sampling (prevents dark border halos) and opaque
/// alpha (`255`).
fn box_blur_3pass_bgra(buf: &mut [u8], width: u32, height: u32, radius: usize) {
    let w = width as usize;
    let h = height as usize;
    let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return;
    };
    if w == 0
        || h == 0
        || radius == 0
        || radius > MAX_BLUR_RADIUS
        || buf.len() < expected
    {
        return;
    }

    let mut scratch = vec![0u8; expected];
    let mut col_acc = vec![0u32; w * 3];
    for _ in 0..BLUR_PASSES {
        blur_horizontal_pass(buf, &mut scratch, w, h, radius);
        blur_vertical_pass_row_major(&scratch, buf, &mut col_acc, w, h, radius);
    }
}

fn blur_horizontal_pass(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
) {
    let Ok(radius_u32) = u32::try_from(radius) else {
        return;
    };
    let Some(diameter) =
        radius_u32.checked_mul(2).and_then(|d| d.checked_add(1))
    else {
        return;
    };
    let half = diameter / 2;
    let repeat = radius_u32 + 1;
    let max_x = w - 1;

    for y in 0..h {
        let row = y * w * 4;
        let first = row;
        let mut acc_b = u32::from(src[first]) * repeat;
        let mut acc_g = u32::from(src[first + 1]) * repeat;
        let mut acc_r = u32::from(src[first + 2]) * repeat;
        for k in 1..=radius {
            let sx = k.min(max_x);
            let idx = row + sx * 4;
            acc_b += u32::from(src[idx]);
            acc_g += u32::from(src[idx + 1]);
            acc_r += u32::from(src[idx + 2]);
        }

        for x in 0..w {
            let out_idx = row + x * 4;
            dst[out_idx] = ((acc_b + half) / diameter) as u8;
            dst[out_idx + 1] = ((acc_g + half) / diameter) as u8;
            dst[out_idx + 2] = ((acc_r + half) / diameter) as u8;
            dst[out_idx + 3] = 255;

            let leave_x = x.saturating_sub(radius);
            let enter_x = (x + radius + 1).min(max_x);
            let leave_idx = row + leave_x * 4;
            let enter_idx = row + enter_x * 4;
            acc_b =
                acc_b + u32::from(src[enter_idx]) - u32::from(src[leave_idx]);
            acc_g = acc_g + u32::from(src[enter_idx + 1])
                - u32::from(src[leave_idx + 1]);
            acc_r = acc_r + u32::from(src[enter_idx + 2])
                - u32::from(src[leave_idx + 2]);
        }
    }
}

/// Row-major vertical sliding-window pass: keeps a sequential `w * 3` `u32`
/// column accumulator in L1 cache so every read/write on `src`, `dst`, and
/// `acc` is strictly contiguous row-by-row.
fn blur_vertical_pass_row_major(
    src: &[u8],
    dst: &mut [u8],
    acc: &mut [u32],
    w: usize,
    h: usize,
    radius: usize,
) {
    let Ok(radius_u32) = u32::try_from(radius) else {
        return;
    };
    let Some(diameter) =
        radius_u32.checked_mul(2).and_then(|d| d.checked_add(1))
    else {
        return;
    };
    let half = diameter / 2;
    let repeat = radius_u32 + 1;
    let max_y = h - 1;
    let stride = w * 4;

    let top_row = &src[..stride];
    for x in 0..w {
        let sx = x * 4;
        let ax = x * 3;
        acc[ax] = u32::from(top_row[sx]) * repeat;
        acc[ax + 1] = u32::from(top_row[sx + 1]) * repeat;
        acc[ax + 2] = u32::from(top_row[sx + 2]) * repeat;
    }

    for k in 1..=radius {
        let sy = k.min(max_y);
        let srow = &src[sy * stride..(sy + 1) * stride];
        for x in 0..w {
            let sx = x * 4;
            let ax = x * 3;
            acc[ax] += u32::from(srow[sx]);
            acc[ax + 1] += u32::from(srow[sx + 1]);
            acc[ax + 2] += u32::from(srow[sx + 2]);
        }
    }

    for y in 0..h {
        let drow = &mut dst[y * stride..(y + 1) * stride];
        for x in 0..w {
            let dx = x * 4;
            let ax = x * 3;
            drow[dx] = ((acc[ax] + half) / diameter) as u8;
            drow[dx + 1] = ((acc[ax + 1] + half) / diameter) as u8;
            drow[dx + 2] = ((acc[ax + 2] + half) / diameter) as u8;
            drow[dx + 3] = 255;
        }

        if y + 1 < h {
            let leave_y = y.saturating_sub(radius);
            let enter_y = (y + radius + 1).min(max_y);
            let leave_row = &src[leave_y * stride..(leave_y + 1) * stride];
            let enter_row = &src[enter_y * stride..(enter_y + 1) * stride];
            for x in 0..w {
                let sx = x * 4;
                let ax = x * 3;
                acc[ax] = acc[ax] + u32::from(enter_row[sx])
                    - u32::from(leave_row[sx]);
                acc[ax + 1] = acc[ax + 1] + u32::from(enter_row[sx + 1])
                    - u32::from(leave_row[sx + 1]);
                acc[ax + 2] = acc[ax + 2] + u32::from(enter_row[sx + 2])
                    - u32::from(leave_row[sx + 2]);
            }
        }
    }
}

/// Wraps a BGRA pixel buffer directly into a GPUI [`RenderImage`] (GPUI's
/// DirectX and Metal image atlases expect native BGRA bytes inside
/// `image::RgbaImage` frames).
pub fn build_render_image(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    let frame = Frame::new(buffer);
    Some(Arc::new(RenderImage::new(smallvec![frame])))
}

#[cfg(target_os = "windows")]
pub use platform::window_hwnd;

#[cfg(target_os = "windows")]
mod platform {
    use super::ClientPixelSize;
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, IsIconic, IsWindowVisible,
        PW_RENDERFULLCONTENT,
    };

    pub fn window_hwnd(window: &Window) -> Option<HWND> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => {
                Some(HWND(win32.hwnd.get() as *mut c_void))
            }
            _ => None,
        }
    }

    pub fn supports_capture(window: &Window) -> bool {
        window_hwnd(window).is_some()
    }

    /// Waits for DWM to complete its next composition pass so any flip-model
    /// `DirectComposition` frame submitted on the previous frame is latched
    /// before `PrintWindow` reads it. Returns `false` when desktop composition
    /// is disabled or unavailable.
    #[expect(
        unsafe_code,
        reason = "Win32 DwmFlush FFI synchronizes DWM composition before capture"
    )]
    pub fn flush_dwm_composition() -> bool {
        // SAFETY: `DwmFlush` takes no pointers or handles and returns an
        // `HRESULT` indicating whether desktop composition flushed cleanly.
        unsafe { DwmFlush() }.is_ok()
    }

    #[expect(
        unsafe_code,
        reason = "Win32 GetClientRect FFI queries client-area dimensions in physical pixels"
    )]
    pub fn client_size(window: &Window) -> Option<ClientPixelSize> {
        let hwnd = window_hwnd(window)?;
        let mut rect = RECT::default();
        // SAFETY: `hwnd` came from GPUI's live `Window` handle and `rect` is a
        // valid stack-allocated output struct.
        unsafe { GetClientRect(hwnd, &raw mut rect) }.ok()?;
        let width = u32::try_from(rect.right.checked_sub(rect.left)?).ok()?;
        let height = u32::try_from(rect.bottom.checked_sub(rect.top)?).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        Some(ClientPixelSize { width, height })
    }

    struct ScreenDcGuard {
        hwnd: Option<HWND>,
        dc: HDC,
    }

    impl Drop for ScreenDcGuard {
        #[expect(
            unsafe_code,
            reason = "Win32 ReleaseDC FFI releases the owned window device context on drop"
        )]
        fn drop(&mut self) {
            if !self.dc.is_invalid() {
                // SAFETY: `self.dc` was obtained from `GetDC(self.hwnd)` and is
                // released once here.
                unsafe {
                    let _ = ReleaseDC(self.hwnd, self.dc);
                }
            }
        }
    }

    struct MemDcGuard(HDC);

    impl Drop for MemDcGuard {
        #[expect(
            unsafe_code,
            reason = "Win32 DeleteDC FFI deletes the owned compatible memory DC on drop"
        )]
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was created by `CreateCompatibleDC` and is
                // deleted once here after any selected bitmap is restored.
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct BitmapGuard(HBITMAP);

    impl Drop for BitmapGuard {
        #[expect(
            unsafe_code,
            reason = "Win32 DeleteObject FFI destroys the owned DIB section bitmap on drop"
        )]
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was created by `CreateDIBSection` and is
                // deselected before this guard drops.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0.0));
                }
            }
        }
    }

    struct SelectGuard {
        dc: HDC,
        prev: HGDIOBJ,
    }

    impl Drop for SelectGuard {
        #[expect(
            unsafe_code,
            reason = "Win32 SelectObject FFI restores the prior GDI object before DC/bitmap destruction"
        )]
        fn drop(&mut self) {
            if !self.dc.is_invalid() && !self.prev.is_invalid() {
                // SAFETY: Restores the DC's prior GDI object before the DIB
                // section and memory DC are destroyed.
                unsafe {
                    let _ = SelectObject(self.dc, self.prev);
                }
            }
        }
    }

    /// Captures `window`'s rendered surface via `PrintWindow(PW_RENDERFULLCONTENT)`
    /// into a top-down 32bpp BGRA DIB and lets `f` inspect & downsample the
    /// client ROI in-place without allocating a full-window copy.
    #[expect(
        unsafe_code,
        reason = "Win32 GDI PrintWindow/CreateDIBSection FFI and DIB pixel slice view"
    )]
    pub fn with_captured_window_roi<T>(
        window: &Window,
        f: impl FnOnce(&[u8], usize, usize, usize, ClientPixelSize) -> Option<T>,
    ) -> Option<T> {
        let hwnd = window_hwnd(window)?;
        let mut win_rect = RECT::default();
        let mut client_rect = RECT::default();
        let mut client_origin = POINT { x: 0, y: 0 };

        // SAFETY: `hwnd` is a live window handle borrowed from GPUI's `Window`.
        let visible = unsafe {
            IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
        };
        if !visible {
            return None;
        }
        // SAFETY: `hwnd` is live and `win_rect`, `client_rect`, and
        // `client_origin` are valid stack-allocated Win32 output structs.
        let coords_ok = unsafe {
            GetWindowRect(hwnd, &raw mut win_rect).ok()?;
            GetClientRect(hwnd, &raw mut client_rect).ok()?;
            ClientToScreen(hwnd, &raw mut client_origin).as_bool()
        };
        if !coords_ok {
            return None;
        }

        let win_w = win_rect.right.checked_sub(win_rect.left)?;
        let win_h = win_rect.bottom.checked_sub(win_rect.top)?;
        let client_w = client_rect.right.checked_sub(client_rect.left)?;
        let client_h = client_rect.bottom.checked_sub(client_rect.top)?;
        if win_w <= 0 || win_h <= 0 || client_w <= 0 || client_h <= 0 {
            return None;
        }

        let off_x = client_origin.x.saturating_sub(win_rect.left).max(0);
        let off_y = client_origin.y.saturating_sub(win_rect.top).max(0);
        let crop_w = client_w.min(win_w.saturating_sub(off_x));
        let crop_h = client_h.min(win_h.saturating_sub(off_y));
        if crop_w <= 0 || crop_h <= 0 {
            return None;
        }

        let win_w_u = usize::try_from(win_w).ok()?;
        let win_h_u = usize::try_from(win_h).ok()?;
        let off_x_u = usize::try_from(off_x).ok()?;
        let off_y_u = usize::try_from(off_y).ok()?;
        let crop_w_u32 = u32::try_from(crop_w).ok()?;
        let crop_h_u32 = u32::try_from(crop_h).ok()?;
        let src_stride = win_w_u.checked_mul(4)?;
        let total_bytes = src_stride.checked_mul(win_h_u)?;

        // SAFETY: `hwnd` is live; the returned DC is released by `screen_guard`.
        let screen_dc = unsafe { GetDC(Some(hwnd)) };
        if screen_dc.is_invalid() {
            return None;
        }
        let screen_guard = ScreenDcGuard {
            hwnd: Some(hwnd),
            dc: screen_dc,
        };

        // SAFETY: `screen_guard.dc` is a valid non-null HDC; the returned
        // memory DC is deleted by `mem_guard`.
        let mem_dc = unsafe { CreateCompatibleDC(Some(screen_guard.dc)) };
        if mem_dc.is_invalid() {
            return None;
        }
        let mem_guard = MemDcGuard(mem_dc);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).ok()?,
                biWidth: win_w,
                biHeight: -win_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = null_mut();
        // SAFETY: `mem_guard.0` is a valid memory DC, `bmi` is a valid
        // `BITMAPINFO`, and `bits` is a valid out-pointer; `bitmap_guard`
        // destroys the returned handle.
        let bitmap = unsafe {
            CreateDIBSection(
                Some(mem_guard.0),
                &raw const bmi,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )
        }
        .ok()?;
        if bitmap.is_invalid() {
            return None;
        }
        let bitmap_guard = BitmapGuard(bitmap);
        if bits.is_null() {
            return None;
        }

        // SAFETY: `mem_guard.0` and `bitmap_guard.0` are valid owned GDI
        // handles; `_select_guard` restores `prev` before either drops.
        let prev =
            unsafe { SelectObject(mem_guard.0, HGDIOBJ(bitmap_guard.0.0)) };
        if prev.is_invalid() {
            return None;
        }
        let _select_guard = SelectGuard {
            dc: mem_guard.0,
            prev,
        };

        // SAFETY: `hwnd` is live and `mem_guard.0` has `bitmap_guard` selected;
        // `GdiFlush` completes all GDI writes before `bits` is read.
        let captured = unsafe {
            PrintWindow(
                hwnd,
                mem_guard.0,
                PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT),
            )
            .as_bool()
                && GdiFlush().as_bool()
        };
        if !captured {
            return None;
        }

        // SAFETY: `CreateDIBSection` allocated `total_bytes` (`win_w * win_h * 4`)
        // bytes at `bits` owned by `bitmap_guard`, `GdiFlush` completed all
        // writes, and `bitmap_guard` outlives `src`.
        let src = unsafe {
            std::slice::from_raw_parts(bits.cast::<u8>(), total_bytes)
        };
        f(
            src,
            src_stride,
            off_x_u,
            off_y_u,
            ClientPixelSize {
                width: crop_w_u32,
                height: crop_h_u32,
            },
        )
    }
}

#[cfg(not(target_os = "windows"))]
#[expect(
    clippy::missing_const_for_fn,
    reason = "non-Windows no-op stubs mirror the runtime Windows platform API"
)]
mod platform {
    use super::ClientPixelSize;
    use gpui::Window;

    pub fn supports_capture(_window: &Window) -> bool {
        false
    }

    pub fn flush_dwm_composition() -> bool {
        false
    }

    pub fn client_size(_window: &Window) -> Option<ClientPixelSize> {
        None
    }

    pub fn with_captured_window_roi<T>(
        _window: &Window,
        _f: impl FnOnce(&[u8], usize, usize, usize, ClientPixelSize) -> Option<T>,
    ) -> Option<T> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext, div};

    fn solid_bgra(w: u32, h: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&pixel);
        }
        buf
    }

    fn reference_vertical_box_blur(
        src: &[u8],
        width: usize,
        height: usize,
        radius: usize,
    ) -> Vec<u8> {
        let mut dst = vec![0u8; width * height * 4];
        let diameter = (radius * 2 + 1) as u32;
        let half = diameter / 2;
        let stride = width * 4;
        for row_idx in 0..height {
            for col_idx in 0..width {
                let mut sum_b = 0u32;
                let mut sum_g = 0u32;
                let mut sum_r = 0u32;
                for offset in 0..=(radius * 2) {
                    let sy = (row_idx + offset)
                        .saturating_sub(radius)
                        .min(height - 1);
                    let idx = sy * stride + col_idx * 4;
                    sum_b += u32::from(src[idx]);
                    sum_g += u32::from(src[idx + 1]);
                    sum_r += u32::from(src[idx + 2]);
                }
                let out_idx = row_idx * stride + col_idx * 4;
                dst[out_idx] = ((sum_b + half) / diameter) as u8;
                dst[out_idx + 1] = ((sum_g + half) / diameter) as u8;
                dst[out_idx + 2] = ((sum_r + half) / diameter) as u8;
                dst[out_idx + 3] = 255;
            }
        }
        dst
    }

    #[test]
    fn parallel_blur_matches_serial_at_fractional_dpi_and_uneven_edges() {
        let size = ClientPixelSize {
            width: 1281,
            height: 1023,
        };
        let stride: usize = 1300 * 4;
        let pixels: Vec<_> = (0..stride * 1030)
            .map(|i| ((i * 37) ^ (i >> 11)).to_le_bytes()[0])
            .collect();
        let target = target_blur_dimensions(size.width, size.height, 1.25);
        let blur = |workers| {
            blur_roi(&pixels, stride, (5, 3), size, target, workers).unwrap()
        };
        let expected = blur(1);
        assert!(expected == blur(2));
        assert!(expected == blur(6));
    }

    #[test]
    fn target_blur_dimensions_scales_and_floors_cleanly() {
        assert_eq!(target_blur_dimensions(1280, 820, 1.0), (640, 410));
        assert_eq!(target_blur_dimensions(900, 640, 1.0), (450, 320));
        // DPI-invariant blur size on 150% and 200% displays.
        assert_eq!(target_blur_dimensions(1920, 1230, 1.5), (640, 410));
        assert_eq!(target_blur_dimensions(2560, 1640, 2.0), (640, 410));
        // Floors at 16px when source is larger than 16px, never upscales tiny frames.
        assert_eq!(target_blur_dimensions(40, 24, 1.0), (20, 16));
        assert_eq!(target_blur_dimensions(8, 12, 1.0), (8, 12));
        assert_eq!(target_blur_dimensions(0, 100, 1.0), (0, 50));
    }

    #[test]
    fn downsample_averages_blocks_and_forces_opaque_alpha() {
        // 8x4 frame split into left (B=20,G=40,R=60,A=0) and right (B=100,G=120,R=140,A=12).
        let mut src = Vec::with_capacity(8 * 4 * 4);
        for _y in 0..4 {
            for x in 0..8 {
                if x < 4 {
                    src.extend_from_slice(&[20, 40, 60, 0]);
                } else {
                    src.extend_from_slice(&[100, 120, 140, 12]);
                }
            }
        }
        let dst = downsample_bgra(&src, 8, 4, 2, 1).expect("valid downsample");
        assert_eq!(dst, vec![20, 40, 60, 255, 100, 120, 140, 255]);

        // Single-pixel average of both halves -> [60, 80, 100, 255].
        let avg = downsample_bgra(&src, 8, 4, 1, 1).expect("valid downsample");
        assert_eq!(avg, vec![60, 80, 100, 255]);
    }

    #[test]
    fn strided_roi_downsample_and_blank_check_ignore_outer_border() {
        // 12x10 outer window DIB whose border is pure black [0,0,0,0] while the
        // 8x4 client ROI at (off_x=2, off_y=3) holds non-black left/right colors.
        let win_w = 12usize;
        let win_h = 10usize;
        let stride = win_w * 4;
        let mut dib = vec![0u8; stride * win_h];
        for y in 0..4usize {
            for x in 0..8usize {
                let idx = (3 + y) * stride + (2 + x) * 4;
                if x < 4 {
                    dib[idx..idx + 4].copy_from_slice(&[26, 28, 28, 255]);
                } else {
                    dib[idx..idx + 4].copy_from_slice(&[106, 128, 148, 0]);
                }
            }
        }

        assert!(!is_blank_or_black_bgra_roi(&dib, stride, 2, 3, 8, 4));
        // Shifting ROI to top-left 4x2 black border must fail closed.
        assert!(is_blank_or_black_bgra_roi(&dib, stride, 0, 0, 4, 2));
        // Out-of-bounds ROI fails closed.
        assert!(is_blank_or_black_bgra_roi(&dib, stride, 8, 3, 8, 4));
        assert!(downsample_bgra_roi(&dib, stride, 8, 3, 8, 4, 2, 1).is_none());

        let downsampled =
            downsample_bgra_roi(&dib, stride, 2, 3, 8, 4, 2, 1).expect("roi");
        assert_eq!(downsampled, vec![26, 28, 28, 255, 106, 128, 148, 255]);
    }

    #[test]
    fn downsample_u64_accumulates_beyond_u32_limit_without_overflow() {
        // 5000x4000 = 20_000_000 pixels; 255 * 20_000_000 = 5_100_000_000 > u32::MAX.
        let src = solid_bgra(5000, 4000, [255, 200, 100, 0]);
        let dst = downsample_bgra(&src, 5000, 4000, 1, 1)
            .expect("u64 downsample must not overflow");
        assert_eq!(dst, vec![255, 200, 100, 255]);
    }

    #[test]
    fn row_major_vertical_blur_matches_naive_reference_and_rejects_huge_radius()
    {
        let width = 17usize;
        let height = 19usize;
        let mut src = Vec::with_capacity(width * height * 4);
        for row_idx in 0..height {
            for col_idx in 0..width {
                let blue = ((col_idx * 13 + row_idx * 29) % 256) as u8;
                let green = ((col_idx * 7 + row_idx * 41) % 256) as u8;
                let red = ((col_idx * 31 + row_idx * 11) % 256) as u8;
                src.extend_from_slice(&[blue, green, red, 0]);
            }
        }
        let mut actual = vec![0u8; src.len()];
        let mut col_acc = vec![0u32; width * 3];
        blur_vertical_pass_row_major(
            &src,
            &mut actual,
            &mut col_acc,
            width,
            height,
            2,
        );
        let expected = reference_vertical_box_blur(&src, width, height, 2);
        assert_eq!(actual, expected);

        // Large / overflowing radius values must safely no-op without panic or div-by-zero.
        let untouched = src.clone();
        let mut guarded = src;
        box_blur_3pass_bgra(
            &mut guarded,
            width as u32,
            height as u32,
            MAX_BLUR_RADIUS + 1,
        );
        assert_eq!(guarded, untouched);
        box_blur_3pass_bgra(
            &mut guarded,
            width as u32,
            height as u32,
            usize::MAX,
        );
        assert_eq!(guarded, untouched);
    }

    #[test]
    fn uniform_color_preserved_without_edge_halo() {
        for sample in
            [[26, 28, 28, 255], [247, 248, 248, 255], [180, 95, 42, 0]]
        {
            let mut downsampled =
                downsample_bgra(&solid_bgra(64, 64, sample), 64, 64, 16, 16)
                    .expect("downsample");
            box_blur_3pass_bgra(&mut downsampled, 16, 16, BLUR_RADIUS);
            for (idx, chunk) in
                downsampled.as_chunks::<4>().0.iter().enumerate()
            {
                assert_eq!(
                    *chunk,
                    [sample[0], sample[1], sample[2], 255],
                    "pixel {idx} drifted or darkened near border"
                );
            }
        }
    }

    #[test]
    fn step_edge_smooths_monotonically_without_overshoot() {
        let w = 48u32;
        let h = 24u32;
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { 20u8 } else { 220u8 };
                buf.extend_from_slice(&[v, v, v, 255]);
            }
        }
        box_blur_3pass_bgra(&mut buf, w, h, BLUR_RADIUS);

        // Middle row must transition smoothly and monotonically from 20 to 220.
        let mid_y = (h / 2) as usize;
        let row: Vec<u8> = (0..w as usize)
            .map(|x| buf[(mid_y * w as usize + x) * 4])
            .collect();
        assert_eq!(row[0], 20);
        assert_eq!(row[row.len() - 1], 220);
        for pair in row.windows(2) {
            assert!(
                pair[0] <= pair[1],
                "step edge must stay monotonic: {row:?}"
            );
        }
        // Center pixels near the step must be genuinely smoothed (strictly between endpoints).
        let transition_count =
            row.iter().filter(|&&v| v > 25 && v < 215).count();
        assert!(
            transition_count >= BLUR_RADIUS * 2,
            "expected smooth Gaussian-like transition band, got {transition_count}: {row:?}"
        );
    }

    #[test]
    fn blank_and_black_frames_are_rejected_fail_closed() {
        let all_zero = solid_bgra(64, 64, [0, 0, 0, 0]);
        assert!(is_blank_or_black_bgra(&all_zero, 64, 64));

        let opaque_black = solid_bgra(64, 64, [0, 0, 0, 255]);
        assert!(is_blank_or_black_bgra(&opaque_black, 64, 64));

        // Truncated buffer fails closed.
        assert!(is_blank_or_black_bgra(&[255; 12], 64, 64));

        // Flowy dark canvas (#1c1c1a -> BGRA [26, 28, 28, 255]) is valid.
        let flowy_dark = solid_bgra(64, 64, [26, 28, 28, 255]);
        assert!(!is_blank_or_black_bgra(&flowy_dark, 64, 64));
    }

    struct EmptyView;

    impl Render for EmptyView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl gpui::IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn cache_invalidates_on_resize_theme_flip_clear_and_generation_bump(
        cx: &mut TestAppContext,
    ) {
        let (_view, cx) = cx.add_window_view(|_, _| EmptyView);
        cx.update(|window, cx| {
            // Headless TestWindow cleanly reports no native handle and returns None.
            assert!(!supports_backdrop_capture(window));
            assert!(
                capture_blurred_backdrop_with_options(window, false).is_none()
            );
            assert!(
                capture_blurred_backdrop_with_options(window, true).is_none()
            );

            let img = build_render_image(
                16,
                16,
                solid_bgra(16, 16, [26, 28, 28, 255]),
            )
            .expect("render image");
            let size = ClientPixelSize {
                width: 1280,
                height: 820,
            };
            let mut cache = BackdropBlurCache::new();
            cache.store(Arc::clone(&img), size, true, window, cx);

            assert!(cache.is_valid_for(Some(size), true));
            assert!(!cache.is_valid_for(
                Some(ClientPixelSize {
                    width: 900,
                    height: 640,
                }),
                true
            ));
            assert!(!cache.is_valid_for(Some(size), false));
            assert!(cache.snapshot_for_theme(true).is_some());
            assert!(cache.snapshot_for_theme(false).is_none());

            // Starting a pending capture drops cached snapshot and mints a monotonic token.
            let gen1 = cache.begin_pending_capture(window, cx);
            assert!(cache.is_capture_pending());
            assert!(cache.is_pending_generation(gen1));
            assert!(cache.snapshot_for_theme(true).is_none());

            // Clearing or restarting supersedes `gen1`, so stale completions no-op.
            cache.clear(window, cx);
            assert!(!cache.is_capture_pending());
            assert!(!cache.is_pending_generation(gen1));
            assert!(!cache.complete_pending_capture(gen1, true, window, cx));

            let gen2 = cache.begin_pending_capture(window, cx);
            assert!(gen2 > gen1);
            assert!(!cache.is_pending_generation(gen1));
            assert!(cache.is_pending_generation(gen2));
            assert!(!cache.complete_pending_capture(gen1, true, window, cx));
            assert!(cache.is_pending_generation(gen2));

            cache.clear(window, cx);
            assert!(!cache.is_capture_pending());
            assert!(cache.snapshot_for_theme(true).is_none());
        });
    }
}
