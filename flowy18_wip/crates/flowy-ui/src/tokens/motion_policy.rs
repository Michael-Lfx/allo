//! OS-aware motion policy resolution (`FLOWY_REDUCED_MOTION` > `FLOWY_E2E_ISOLATED` > OS setting).

use crate::MotionPolicy;

/// Resolves the deterministic motion policy from environment overrides
/// (`FLOWY_REDUCED_MOTION` > `FLOWY_E2E_ISOLATED=1` > `Full`), independent of
/// headless host/CI OS visual-effects flags.
#[must_use]
pub(super) fn active_motion_policy() -> MotionPolicy {
    let reduced = std::env::var("FLOWY_REDUCED_MOTION").ok();
    let isolated = std::env::var("FLOWY_E2E_ISOLATED").ok();
    resolve_motion_policy(reduced.as_deref(), isolated.as_deref(), None)
}

/// Resolves the desktop runtime motion policy for real app launch
/// (`FLOWY_REDUCED_MOTION` > `FLOWY_E2E_ISOLATED=1` > cached OS setting > `Full`).
#[must_use]
pub(super) fn desktop_motion_policy() -> MotionPolicy {
    let reduced = std::env::var("FLOWY_REDUCED_MOTION").ok();
    let isolated = std::env::var("FLOWY_E2E_ISOLATED").ok();
    resolve_motion_policy(
        reduced.as_deref(),
        isolated.as_deref(),
        system_client_area_animation_enabled(),
    )
}

#[must_use]
fn resolve_motion_policy(
    reduced_env: Option<&str>,
    isolated_env: Option<&str>,
    os_client_area_animation: Option<bool>,
) -> MotionPolicy {
    if let Some(raw) = reduced_env {
        let trimmed = raw.trim();
        if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
            return MotionPolicy::Reduced;
        }
        if trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
            return MotionPolicy::Full;
        }
    }
    if isolated_env.is_some_and(|v| v.trim() == "1") {
        return MotionPolicy::Reduced;
    }
    if os_client_area_animation == Some(false) {
        return MotionPolicy::Reduced;
    }
    MotionPolicy::Full
}

#[cfg(windows)]
fn system_client_area_animation_enabled() -> Option<bool> {
    static CACHED: std::sync::OnceLock<Option<bool>> =
        std::sync::OnceLock::new();
    *CACHED.get_or_init(query_windows_client_area_animation)
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 SystemParametersInfoW FFI queries OS client-area animation preference"
)]
fn query_windows_client_area_animation() -> Option<bool> {
    use std::ffi::c_void;

    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
    }
    let mut enabled: i32 = 1;
    // SAFETY: `SystemParametersInfoW` with `SPI_GETCLIENTAREAANIMATION` writes
    // a single Win32 `BOOL` (`i32`) into `pv_param`. `&raw mut enabled` points
    // to a valid, aligned stack `i32` for the duration of the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&raw mut enabled).cast::<c_void>(),
            0,
        )
    };
    (ok != 0).then_some(enabled != 0)
}

#[cfg(not(windows))]
const fn system_client_area_animation_enabled() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_motion_policy_enforces_env_isolated_and_os_precedence() {
        assert_eq!(
            resolve_motion_policy(Some("1"), None, Some(true)),
            MotionPolicy::Reduced
        );
        assert_eq!(
            resolve_motion_policy(Some("true"), None, Some(true)),
            MotionPolicy::Reduced
        );
        assert_eq!(
            resolve_motion_policy(Some("TRUE"), None, None),
            MotionPolicy::Reduced
        );
        assert_eq!(
            resolve_motion_policy(Some("0"), Some("1"), Some(false)),
            MotionPolicy::Full
        );
        assert_eq!(
            resolve_motion_policy(Some("false"), Some("1"), Some(false)),
            MotionPolicy::Full
        );
        assert_eq!(
            resolve_motion_policy(None, Some("1"), Some(true)),
            MotionPolicy::Reduced
        );
        assert_eq!(
            resolve_motion_policy(None, None, Some(false)),
            MotionPolicy::Reduced
        );
        assert_eq!(
            resolve_motion_policy(None, None, Some(true)),
            MotionPolicy::Full
        );
        assert_eq!(resolve_motion_policy(None, None, None), MotionPolicy::Full);
    }
}
