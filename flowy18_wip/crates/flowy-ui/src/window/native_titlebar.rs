//! Platform native window titlebar appearance synchronization.
//!
//! On Windows 11+, aligns the native caption bar and title text with the
//! window-scoped [`ResolvedTheme`] (`DWMWA_USE_IMMERSIVE_DARK_MODE`,
//! `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`). Unsupported Windows 10 builds,
//! headless test windows without an `HWND`, and non-Windows targets degrade
//! cleanly with no errors or panics.

use crate::ResolvedTheme;
#[cfg(any(target_os = "windows", test))]
use gpui::Rgba;
use gpui::Window;

#[cfg(any(target_os = "windows", test))]
fn channel_to_u8(value: f32) -> u8 {
    if value.is_nan() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Converts a [`gpui::Rgba`] color into a Win32 `COLORREF` (`0x00BBGGRR`).
#[cfg(any(target_os = "windows", test))]
#[must_use]
fn rgba_to_win32_colorref(color: Rgba) -> u32 {
    let r = u32::from(channel_to_u8(color.r));
    let g = u32::from(channel_to_u8(color.g));
    let b = u32::from(channel_to_u8(color.b));
    (b << 16) | (g << 8) | r
}

/// Synchronizes the native OS titlebar appearance with `theme`.
///
/// On Windows, updates DWM immersive dark mode, caption background
/// (`theme.canvas()`), and caption text (`theme.ink()`) when a real `HWND` is
/// available; unsupported DWM attributes on older Windows builds and headless
/// test windows are ignored cleanly. On non-Windows platforms this is a no-op
/// (`cx.set_window_appearance` handles macOS).
pub fn sync_native_titlebar_appearance(window: &Window, theme: &ResolvedTheme) {
    platform::sync(window, *theme);
}

#[cfg(target_os = "windows")]
mod platform {
    use super::rgba_to_win32_colorref;
    use crate::ResolvedTheme;
    use gpui::Window;
    use std::ffi::c_void;
    use std::mem::size_of_val;
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
    };

    #[expect(
        unsafe_code,
        reason = "Win32 DwmSetWindowAttribute FFI synchronizes native titlebar colors"
    )]
    fn set_dwm_attribute<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: &T) {
        let size = u32::try_from(size_of_val(value)).unwrap_or(0);
        if size == 0 {
            return;
        }
        // SAFETY: `hwnd` comes from GPUI's live `Window` via `HasWindowHandle`,
        // `value` points to a stack-allocated Win32 ABI scalar (`i32` /
        // `COLORREF`) of `size` bytes, and unsupported attributes on older
        // Windows builds cleanly return an error `HRESULT` ignored here.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attr,
                (&raw const *value).cast::<c_void>(),
                size,
            )
        };
    }

    pub(super) fn sync(window: &Window, theme: ResolvedTheme) {
        let Some(hwnd) = crate::backdrop_blur::window_hwnd(window) else {
            return;
        };
        let dark_mode: i32 = i32::from(theme.dark);
        let caption = COLORREF(rgba_to_win32_colorref(theme.canvas()));
        let text = COLORREF(rgba_to_win32_colorref(theme.ink()));
        set_dwm_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_mode);
        set_dwm_attribute(hwnd, DWMWA_CAPTION_COLOR, &caption);
        set_dwm_attribute(hwnd, DWMWA_TEXT_COLOR, &text);
    }
}

#[cfg(not(target_os = "windows"))]
#[expect(
    clippy::missing_const_for_fn,
    reason = "non-Windows no-op stub mirrors Windows platform::sync signature"
)]
mod platform {
    use crate::ResolvedTheme;
    use gpui::Window;

    pub(super) fn sync(_window: &Window, _theme: ResolvedTheme) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThemeMode, ThemeOptions};
    use gpui::{Context, IntoElement, Render, TestAppContext, div, rgb};

    #[test]
    fn rgba_to_win32_colorref_packs_bbggrr_for_theme_and_edge_cases() {
        // Light canvas #f8f8f7 -> 0x00f7f8f8
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(rgba_to_win32_colorref(light.canvas()), 0x00f7_f8f8);
        assert_eq!(rgba_to_win32_colorref(light.ink()), 0x001c_1c1c);

        // Dark canvas #1c1c1a -> 0x001a1c1c; dark ink #f4f3ef -> 0x00eff3f4
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(rgba_to_win32_colorref(dark.canvas()), 0x001a_1c1c);
        assert_eq!(rgba_to_win32_colorref(dark.ink()), 0x00ef_f3f4);

        // Asymmetric channels confirm exact 0x00BBGGRR order.
        assert_eq!(rgba_to_win32_colorref(rgb(0x0012_3456)), 0x0056_3412);

        // Out-of-range and non-finite channels clamp cleanly without wrapping.
        assert_eq!(
            rgba_to_win32_colorref(Rgba {
                r: -0.25,
                g: 0.5,
                b: 1.5,
                a: 0.4,
            }),
            0x00ff_8000
        );
        assert_eq!(
            rgba_to_win32_colorref(Rgba {
                r: f32::NAN,
                g: f32::NEG_INFINITY,
                b: f32::INFINITY,
                a: f32::NAN,
            }),
            0x00ff_0000
        );
    }

    #[gpui::test]
    fn sync_native_titlebar_appearance_no_ops_safely_on_headless_window(
        cx: &mut TestAppContext,
    ) {
        struct EmptyView;

        impl Render for EmptyView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                div()
            }
        }

        let (_view, cx) = cx.add_window_view(|_, _| EmptyView);
        cx.update(|window, _cx| {
            let light = ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Light,
                    ..ThemeOptions::default()
                },
                false,
            );
            let dark = ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Dark,
                    ..ThemeOptions::default()
                },
                false,
            );
            sync_native_titlebar_appearance(window, &light);
            sync_native_titlebar_appearance(window, &dark);
        });
    }
}
