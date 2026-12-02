//! Self-contained modal backdrop blur capture, fast separable box blur, and
//! window-scoped GPUI image cache.
//!
//! `gpui-pre =0.3.14` does not provide native element-level `backdrop-filter`.
//! On Windows, this module captures the live window client pixels with
//! `PrintWindow(PW_RENDERFULLCONTENT)` in native top-down 32bpp BGRA order,
//! downsamples to half logical resolution, applies a 3-pass separable box blur
//! with clamped edge sampling (approximating a crisp ~5px Manus-style frosted
//! Gaussian blur with zero dark border halos), and hands the result to GPUI as
//! a single `Arc<gpui::RenderImage>`.
//!
//! All failures — headless `TestWindow`, non-Windows platforms, zero/blank
//! captures, or window/theme changes — degrade cleanly to `None` so
//! `modal_layer` falls back to solid [`crate::ResolvedTheme::scrim`].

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

/// Number of separable H+V box-blur passes (`3` passes closely approximate a
/// smooth Gaussian kernel).
const BLUR_PASSES: usize = 3;

/// Physical client-area pixel dimensions `(width, height)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientPixelSize {
    pub width: u32,
    pub height: u32,
}

/// Raw top-down BGRA pixels cropped to the exact window client rectangle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedClientFrame {
    pub size: ClientPixelSize,
    pub bgra: Vec<u8>,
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
/// delayed clean-frame capture for popup-to-modal transitions, and deterministic
/// GPU atlas texture release via [`App::drop_image`].
#[derive(Debug, Default)]
pub struct BackdropBlurCache {
    cached: Option<CachedBackdrop>,
    pending_clean_capture: bool,
}

impl BackdropBlurCache {
    /// Creates an empty cache with no retained GPU texture.
    pub const fn new() -> Self {
        Self {
            cached: None,
            pending_clean_capture: false,
        }
    }

    /// Returns whether a popup-to-modal transition is currently waiting one
    /// clean frame before capturing the background.
    pub const fn is_capture_pending(&self) -> bool {
        self.pending_clean_capture
    }

    /// Marks whether a clean-frame capture is pending.
    pub const fn set_capture_pending(&mut self, pending: bool) {
        self.pending_clean_capture = pending;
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

    /// Returns whether a cached snapshot exists and still matches the current
    /// client pixel dimensions and theme polarity.
    pub fn is_valid_for(
        &self,
        client_size: Option<ClientPixelSize>,
        dark: bool,
    ) -> bool {
        self.cached.as_ref().is_some_and(|entry| {
            entry.dark == dark && client_size == Some(entry.client_size)
        })
    }

    /// Stores a newly built snapshot, releasing any previous texture from the
    /// window's GPU atlas first.
    pub fn store(
        &mut self,
        image: Arc<RenderImage>,
        client_size: ClientPixelSize,
        dark: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.drop_cached_image(window, cx);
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
    /// On failure (headless `TestWindow`, non-Windows platform, or blank/black
    /// frame), clears the cache so the caller degrades to solid `theme.scrim()`.
    pub fn capture_now(
        &mut self,
        dark: bool,
        wait_for_dwm_flush: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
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

    /// Releases any cached GPU texture and cancels any pending capture.
    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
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
pub fn window_client_size(window: &Window) -> Option<ClientPixelSize> {
    platform::client_size(window)
}

/// Captures and blurs the live client pixels of `window` into a GPU image.
///
/// Validates that the frame is non-blank, downsamples to half logical
/// resolution, runs a 3-pass separable clamped box blur, and wraps the result
/// into `Arc<RenderImage>`.
pub fn capture_blurred_backdrop(
    window: &Window,
) -> Option<(Arc<RenderImage>, ClientPixelSize)> {
    capture_blurred_backdrop_with_options(window, false)
}

fn capture_blurred_backdrop_with_options(
    window: &Window,
    wait_for_dwm_flush: bool,
) -> Option<(Arc<RenderImage>, ClientPixelSize)> {
    let total_start = Instant::now();
    let flush_ms = if wait_for_dwm_flush {
        let flush_start = Instant::now();
        platform::flush_dwm_composition();
        flush_start.elapsed().as_secs_f64() * 1_000.0
    } else {
        0.0
    };
    let capture_start = Instant::now();
    let captured = platform::capture_window_client_bgra(window)?;
    let capture_ms = capture_start.elapsed().as_secs_f64() * 1_000.0;

    if is_blank_or_black_bgra(
        &captured.bgra,
        captured.size.width,
        captured.size.height,
    ) {
        log::debug!(
            "backdrop_blur: rejected blank/black frame ({}x{}, capture={:.2}ms)",
            captured.size.width,
            captured.size.height,
            capture_ms
        );
        return None;
    }

    let blur_start = Instant::now();
    let scale_factor = window.scale_factor();
    let (blur_w, blur_h) = target_blur_dimensions(
        captured.size.width,
        captured.size.height,
        scale_factor,
    );
    let mut downsampled = downsample_bgra(
        &captured.bgra,
        captured.size.width,
        captured.size.height,
        blur_w,
        blur_h,
    )?;
    box_blur_3pass_bgra(&mut downsampled, blur_w, blur_h, BLUR_RADIUS);
    let image = build_render_image(blur_w, blur_h, downsampled)?;
    let blur_ms = blur_start.elapsed().as_secs_f64() * 1_000.0;
    let total_ms = total_start.elapsed().as_secs_f64() * 1_000.0;
    let mode = if wait_for_dwm_flush {
        "delayed-after-popup"
    } else {
        "immediate"
    };

    if std::env::var_os("FLOWY_BLUR_DEBUG").is_some() {
        log::info!(
            "backdrop_blur: mode={mode} captured {}x{} -> blur {}x{} (scale={:.2}, dwm_flush={:.2}ms, capture={:.2}ms, blur={:.2}ms, total={:.2}ms)",
            captured.size.width,
            captured.size.height,
            blur_w,
            blur_h,
            scale_factor,
            flush_ms,
            capture_ms,
            blur_ms,
            total_ms,
        );
    } else {
        log::debug!(
            "backdrop_blur: mode={mode} captured {}x{} -> blur {}x{} (scale={:.2}, dwm_flush={:.2}ms, capture={:.2}ms, blur={:.2}ms, total={:.2}ms)",
            captured.size.width,
            captured.size.height,
            blur_w,
            blur_h,
            scale_factor,
            flush_ms,
            capture_ms,
            blur_ms,
            total_ms,
        );
    }

    Some((image, captured.size))
}

/// Computes half logical-resolution blur dimensions from physical client
/// dimensions and DPI `scale_factor`, floored at `16px` (or the source size
/// for tiny surfaces).
pub fn target_blur_dimensions(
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

/// Fail-closed blank/black check: samples a 4×4 interior grid across `(width,
/// height)` and returns `true` when the buffer is invalid or every sampled
/// pixel has `B == 0 && G == 0 && R == 0`.
///
/// Flowy's dark canvas is warm near-black `#1c1c1a` (`R=28, G=28, B=26`), never
/// pure `#000000`, so a valid rendered window always has non-zero RGB samples
/// while failed `DirectComposition` captures produce all-zero/black buffers.
pub fn is_blank_or_black_bgra(bgra: &[u8], width: u32, height: u32) -> bool {
    let Some(expected) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return true;
    };
    if width == 0 || height == 0 || bgra.len() < expected {
        return true;
    }

    let w = width as usize;
    let h = height as usize;
    for gy in 0..4usize {
        let y = ((gy * 2 + 1) * h / 8).min(h - 1);
        for gx in 0..4usize {
            let x = ((gx * 2 + 1) * w / 8).min(w - 1);
            let idx = (y * w + x) * 4;
            if bgra[idx] > 0 || bgra[idx + 1] > 0 || bgra[idx + 2] > 0 {
                return false;
            }
        }
    }
    true
}

/// Box-downsamples a BGRA buffer from `(src_w, src_h)` to `(dst_w, dst_h)`
/// using exact area averaging and forces output alpha to `255`.
pub fn downsample_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let expected_src = sw.checked_mul(sh)?.checked_mul(4)?;
    if src.len() < expected_src {
        return None;
    }

    let mut out = vec![0u8; dw.checked_mul(dh)?.checked_mul(4)?];
    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut sum_b = 0u32;
            let mut sum_g = 0u32;
            let mut sum_r = 0u32;
            let mut count = 0u32;
            for y in y0..y1 {
                let row = y * sw * 4;
                for x in x0..x1 {
                    let idx = row + x * 4;
                    sum_b += u32::from(src[idx]);
                    sum_g += u32::from(src[idx + 1]);
                    sum_r += u32::from(src[idx + 2]);
                    count += 1;
                }
            }
            let half = count / 2;
            let out_idx = (dy * dw + dx) * 4;
            out[out_idx] = ((sum_b + half) / count) as u8;
            out[out_idx + 1] = ((sum_g + half) / count) as u8;
            out[out_idx + 2] = ((sum_r + half) / count) as u8;
            out[out_idx + 3] = 255;
        }
    }
    Some(out)
}

/// Runs a 3-pass separable horizontal + vertical box blur in-place on a BGRA
/// buffer with clamped edge sampling (prevents dark border halos) and opaque
/// alpha (`255`).
pub fn box_blur_3pass_bgra(
    buf: &mut [u8],
    width: u32,
    height: u32,
    radius: usize,
) {
    let w = width as usize;
    let h = height as usize;
    let Some(expected) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return;
    };
    if w == 0 || h == 0 || radius == 0 || buf.len() < expected {
        return;
    }

    let mut scratch = vec![0u8; expected];
    for _ in 0..BLUR_PASSES {
        blur_horizontal_pass(buf, &mut scratch, w, h, radius);
        blur_vertical_pass(&scratch, buf, w, h, radius);
    }
}

fn blur_horizontal_pass(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
) {
    let diameter = (radius * 2 + 1) as u32;
    let half = diameter / 2;
    let max_x = w - 1;

    for y in 0..h {
        let row = y * w * 4;
        let first = row;
        let repeat = (radius + 1) as u32;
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

fn blur_vertical_pass(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
) {
    let diameter = (radius * 2 + 1) as u32;
    let half = diameter / 2;
    let max_y = h - 1;
    let stride = w * 4;

    for x in 0..w {
        let col = x * 4;
        let repeat = (radius + 1) as u32;
        let mut acc_b = u32::from(src[col]) * repeat;
        let mut acc_g = u32::from(src[col + 1]) * repeat;
        let mut acc_r = u32::from(src[col + 2]) * repeat;
        for k in 1..=radius {
            let sy = k.min(max_y);
            let idx = sy * stride + col;
            acc_b += u32::from(src[idx]);
            acc_g += u32::from(src[idx + 1]);
            acc_r += u32::from(src[idx + 2]);
        }

        for y in 0..h {
            let out_idx = y * stride + col;
            dst[out_idx] = ((acc_b + half) / diameter) as u8;
            dst[out_idx + 1] = ((acc_g + half) / diameter) as u8;
            dst[out_idx + 2] = ((acc_r + half) / diameter) as u8;
            dst[out_idx + 3] = 255;

            let leave_y = y.saturating_sub(radius);
            let enter_y = (y + radius + 1).min(max_y);
            let leave_idx = leave_y * stride + col;
            let enter_idx = enter_y * stride + col;
            acc_b =
                acc_b + u32::from(src[enter_idx]) - u32::from(src[leave_idx]);
            acc_g = acc_g + u32::from(src[enter_idx + 1])
                - u32::from(src[leave_idx + 1]);
            acc_r = acc_r + u32::from(src[enter_idx + 2])
                - u32::from(src[leave_idx + 2]);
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
mod platform {
    use super::{CapturedClientFrame, ClientPixelSize};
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
        DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, PW_RENDERFULLCONTENT,
    };

    fn window_hwnd(window: &Window) -> Option<HWND> {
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
    /// before `PrintWindow` reads it.
    #[allow(unsafe_code)]
    pub fn flush_dwm_composition() {
        // SAFETY: `DwmFlush` takes no pointers or handles and safely returns an
        // error if DWM composition is unavailable (ignored).
        unsafe {
            let _ = DwmFlush();
        }
    }

    #[allow(unsafe_code)]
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
        #[allow(unsafe_code)]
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
        #[allow(unsafe_code)]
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
        #[allow(unsafe_code)]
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
        #[allow(unsafe_code)]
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
    /// into a top-down 32bpp BGRA DIB and crops out the exact physical client
    /// area.
    #[allow(unsafe_code)]
    pub fn capture_window_client_bgra(
        window: &Window,
    ) -> Option<CapturedClientFrame> {
        let hwnd = window_hwnd(window)?;
        let mut win_rect = RECT::default();
        let mut client_rect = RECT::default();
        let mut client_origin = POINT { x: 0, y: 0 };

        // SAFETY: All Win32 handles and pointers below are valid for the scope
        // of this call; GDI objects are owned by RAII guards declared in strict
        // reverse destruction order (select -> bitmap -> mem_dc -> screen_dc).
        unsafe {
            GetWindowRect(hwnd, &raw mut win_rect).ok()?;
            GetClientRect(hwnd, &raw mut client_rect).ok()?;
            if !ClientToScreen(hwnd, &raw mut client_origin).as_bool() {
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

            let screen_dc = GetDC(Some(hwnd));
            if screen_dc.is_invalid() {
                return None;
            }
            let screen_guard = ScreenDcGuard {
                hwnd: Some(hwnd),
                dc: screen_dc,
            };

            let mem_dc = CreateCompatibleDC(Some(screen_guard.dc));
            if mem_dc.is_invalid() {
                return None;
            }
            let mem_guard = MemDcGuard(mem_dc);

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: u32::try_from(size_of::<BITMAPINFOHEADER>())
                        .ok()?,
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
            let bitmap = CreateDIBSection(
                Some(mem_guard.0),
                &raw const bmi,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )
            .ok()?;
            if bitmap.is_invalid() || bits.is_null() {
                return None;
            }
            let bitmap_guard = BitmapGuard(bitmap);

            let prev = SelectObject(mem_guard.0, HGDIOBJ(bitmap_guard.0.0));
            if prev.is_invalid() {
                return None;
            }
            let _select_guard = SelectGuard {
                dc: mem_guard.0,
                prev,
            };

            let ok = PrintWindow(
                hwnd,
                mem_guard.0,
                PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT),
            );
            if !ok.as_bool() {
                return None;
            }

            let win_w_u = usize::try_from(win_w).ok()?;
            let win_h_u = usize::try_from(win_h).ok()?;
            let off_x_u = usize::try_from(off_x).ok()?;
            let off_y_u = usize::try_from(off_y).ok()?;
            let crop_w_u = usize::try_from(crop_w).ok()?;
            let crop_h_u = usize::try_from(crop_h).ok()?;
            let total_bytes = win_w_u.checked_mul(win_h_u)?.checked_mul(4)?;
            let src =
                std::slice::from_raw_parts(bits.cast::<u8>(), total_bytes);

            let src_stride = win_w_u * 4;
            let row_bytes = crop_w_u * 4;
            let mut bgra = Vec::with_capacity(crop_h_u.checked_mul(row_bytes)?);
            for y in 0..crop_h_u {
                let start = (off_y_u + y) * src_stride + off_x_u * 4;
                bgra.extend_from_slice(&src[start..start + row_bytes]);
            }

            Some(CapturedClientFrame {
                size: ClientPixelSize {
                    width: u32::try_from(crop_w).ok()?,
                    height: u32::try_from(crop_h).ok()?,
                },
                bgra,
            })
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(clippy::missing_const_for_fn)]
mod platform {
    use super::{CapturedClientFrame, ClientPixelSize};
    use gpui::Window;

    pub fn supports_capture(_window: &Window) -> bool {
        false
    }

    pub fn flush_dwm_composition() {}

    pub fn client_size(_window: &Window) -> Option<ClientPixelSize> {
        None
    }

    pub fn capture_window_client_bgra(
        _window: &Window,
    ) -> Option<CapturedClientFrame> {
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
    fn cache_invalidates_on_resize_theme_flip_and_clear(
        cx: &mut TestAppContext,
    ) {
        let (_view, cx) = cx.add_window_view(|_, _| EmptyView);
        cx.update(|window, cx| {
            // Headless TestWindow cleanly reports no native handle and returns None.
            assert!(!supports_backdrop_capture(window));
            assert!(capture_blurred_backdrop(window).is_none());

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

            // Pending capture suppresses exposing stale snapshot.
            cache.set_capture_pending(true);
            assert!(cache.is_capture_pending());
            assert!(cache.snapshot_for_theme(true).is_none());

            // Clear drops GPU texture and resets pending state.
            cache.clear(window, cx);
            assert!(!cache.is_capture_pending());
            assert!(cache.snapshot_for_theme(true).is_none());
        });
    }
}
