//! Desktop shell lifecycle: deep link, tray, notify, autostart.

mod autostart;
mod deep_link;
pub mod focus;
mod notify;
#[cfg(target_os = "macos")]
mod open_panel_warm;
// `gpui-tray` bridges several GPUI type graphs behind cargo features; the workspace
// selects `gpui-kit`, whose real package is `gpui-pre`, so the tray types match.
mod tray;
mod wake;

use gpui::App;
use std::cell::RefCell;
use std::sync::OnceLock;

#[expect(
    clippy::derive_partial_eq_without_eq,
    reason = "gpui::actions! macro derives PartialEq without Eq"
)]
mod action_defs {
    gpui::actions!(shell, [ShowMainWindow, QuitApp]);
}
pub use action_defs::{QuitApp, ShowMainWindow};

/// Printed when the tray cannot be created, so the next reader does not have to
/// rediscover which condition is at play on each platform.
///
/// Windows reports only "access denied", and the usual cause is a process whose
/// integrity level is below the shell's: Windows refuses a notification icon to
/// a low-integrity process, which is what a binary executed from a labelled
/// (sandboxed) tree becomes. The other backends need a host to show the icon in.
#[cfg(target_os = "windows")]
const TRAY_UNAVAILABLE_HINT: &str = "os error 5 means the shell refused the icon: a low-integrity process cannot add one. \
     Launch the installed build, or copy the binary out of the labelled tree, and it appears.";
#[cfg(target_os = "macos")]
const TRAY_UNAVAILABLE_HINT: &str = "the icon lives in the menu bar; check that the app owns a normal activation policy \
     (accessory apps still get an icon, background-only ones do not).";
#[cfg(target_os = "linux")]
const TRAY_UNAVAILABLE_HINT: &str = "the icon needs a StatusNotifier/AppIndicator host on the session bus; a bare window \
     manager with no host has nowhere to put it.";

thread_local! {
    static TRAY: RefCell<Option<gpui_tray::Tray>> =
        const { RefCell::new(None) };
    static TRAY_STATUS: RefCell<TrayStatus> =
        const { RefCell::new(TrayStatus::NotInstalled) };
}

/// Availability state of the native system tray integration (Issue #864 T7b).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayStatus {
    /// `flowy_shell::install` has not run yet on this thread.
    NotInstalled,
    /// Native system tray icon is active and ready.
    Available,
    /// Native system tray icon is unavailable; callers must rely on
    /// [`tray_fallback_entries`] and close-to-quit degradation.
    Unavailable(TrayUnavailableReason),
}

/// Structured reason why the native system tray icon is unavailable (T7b).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayUnavailableReason {
    /// Skipped intentionally in isolated E2E (`FLOWY_E2E_ISOLATED=1`) or
    /// headless test sessions.
    IsolatedOrTest,
    /// Windows shell refused `Shell_NotifyIconW` (`os error 5` / `ACCESS_DENIED`),
    /// typically because the binary runs at Low Mandatory Level from a
    /// sandboxed directory.
    WindowsLowIntegrity { detail: String },
    /// Platform tray host is missing or refused icon registration.
    PlatformHostUnavailable { detail: String },
    /// Tray was explicitly closed via [`close_tray`] or application quit.
    Closed,
}

/// Documented fallback entry points guaranteed when the system tray is
/// unavailable (Issue #864 T7b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayFallbackEntry {
    /// OS taskbar (Windows/Linux) or Dock (macOS) restores and focuses the live window.
    TaskbarOrDock,
    /// Relaunching the desktop shortcut signals the running instance via
    /// [`signal_wake`] and brings the main window forward.
    SingleInstanceRelaunchWake,
    /// Closing the main window exits cleanly instead of hiding into an
    /// unreachable tray state.
    CloseButtonQuitsCleanly,
    /// Explicit quit shortcut (`Ctrl+Q` on Windows/Linux, `Cmd+Q` on macOS).
    QuitShortcut,
}

const TRAY_FALLBACK_ENTRIES: &[TrayFallbackEntry] = &[
    TrayFallbackEntry::TaskbarOrDock,
    TrayFallbackEntry::SingleInstanceRelaunchWake,
    TrayFallbackEntry::CloseButtonQuitsCleanly,
    TrayFallbackEntry::QuitShortcut,
];

/// Status of OS-wide global hotkey registration (Issue #864 T7d).
///
/// Explicitly deferred in Phase 1: passing system tray roundtrips (T7a) never
/// substitutes for T7d. Future implementation must separately verify hotkey
/// registration, conflict handling, clean unregistration, and returning focus
/// to the prior external window via [`focus`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalHotkeyStatus {
    /// Not registered in Phase 1; explicitly deferred.
    Deferred,
}

/// Returns the current global hotkey capability status (`Deferred` in Phase 1).
#[must_use]
pub const fn global_hotkey_status() -> GlobalHotkeyStatus {
    GlobalHotkeyStatus::Deferred
}

/// Classify a tray creation error into a structured [`TrayUnavailableReason`].
#[must_use]
pub fn classify_tray_error(error_detail: &str) -> TrayUnavailableReason {
    let lower = error_detail.to_ascii_lowercase();
    if cfg!(target_os = "windows")
        && (lower.contains("os error 5")
            || lower.contains("access is denied")
            || lower.contains("access_denied")
            || lower.contains("shell_notifyiconw"))
    {
        return TrayUnavailableReason::WindowsLowIntegrity {
            detail: error_detail.to_owned(),
        };
    }
    TrayUnavailableReason::PlatformHostUnavailable {
        detail: error_detail.to_owned(),
    }
}

/// Returns the platform-specific remediation hint logged when tray creation
/// fails.
#[must_use]
pub const fn tray_unavailable_hint() -> &'static str {
    TRAY_UNAVAILABLE_HINT
}

/// Returns the documented fallback entry points available when the system tray
/// is unavailable (Issue #864 T7b).
#[must_use]
pub const fn tray_fallback_entries() -> &'static [TrayFallbackEntry] {
    TRAY_FALLBACK_ENTRIES
}

static BRAND: OnceLock<Brand> = OnceLock::new();

struct ShellInstalled;
impl gpui::Global for ShellInstalled {}

struct OpenMainHandler(fn(&mut App));
impl gpui::Global for OpenMainHandler {}

struct NotificationOpened(fn(&str, &mut App));
impl gpui::Global for NotificationOpened {}

/// Route the original toast tag after activating the main window.
pub fn on_notification_opened(handler: fn(&str, &mut App), cx: &mut App) {
    cx.set_global(NotificationOpened(handler));
}

fn notification_response_should_open(action_id: Option<&str>) -> bool {
    matches!(action_id, None | Some("open"))
}

#[derive(Clone, Copy, Debug)]
pub struct Brand {
    pub product: &'static str,
    pub bundle_id: &'static str,
    pub url_scheme: &'static str,
    pub logo_png: &'static [u8],
}

pub use autostart::{
    is_enabled as autostart_enabled, refresh as refresh_autostart,
    set_enabled as set_autostart,
};
pub use deep_link::{
    DeepLink, parse as parse_deep_link,
    parse_with_scheme as parse_deep_link_with_scheme, take_pending,
};
pub use focus::{
    FocusBackend, FocusRestoreOutcome, FocusTracker, NativeWindowId,
    ScopedFocusBackend, WindowCandidate,
    capture_external_foreground_before_activate,
    clear_recorded_external_foreground, is_app_window_foreground_unminimized,
    observe_external_foreground, recorded_external_foreground,
    restore_previous_focus_after_minimize,
};
pub use notify::{
    NotifyKind, show_task_notification, show_update_notification,
};
pub use wake::{WakeSignal, drain_legacy_wake_once, signal_wake, take_wake};

#[expect(
    clippy::expect_used,
    reason = "process startup invariant: configure_brand runs before shell install"
)]
pub fn brand() -> Brand {
    *BRAND
        .get()
        .expect("flowy_shell::configure_brand before brand()")
}

/// Bind product identity before `install`. Needed for autostart paths that run
/// in `main` ahead of the GPUI `run` callback.
pub fn configure_brand(brand: Brand) {
    tracing::debug!(
        target: "flowy.boot",
        stage = "shell::configure_brand",
        product = brand.product,
        scheme = brand.url_scheme,
        "brand"
    );
    let _ = BRAND.set(brand);
}

fn is_windows_package(bundle_id: &str) -> bool {
    cfg!(windows)
        && matches!(bundle_id, "com.Flowy.Studio.Preview" | "com.Flowy.Studio")
}

pub fn enqueue_urls(urls: Vec<String>) {
    tracing::debug!(
        target: "flowy.boot",
        stage = "shell::enqueue_urls",
        count = urls.len(),
        "deep link"
    );
    deep_link::enqueue(urls);
}

/// Parse an opt-in boolean environment flag (`1` or case-insensitive `true`).
#[must_use]
pub fn parse_isolated_flag(raw: Option<&str>) -> bool {
    raw.map(str::trim)
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

/// Returns `true` when running inside an isolated automated E2E session
/// (`FLOWY_E2E_ISOLATED=1` or `true`).
///
/// Isolated runs skip machine-global OS integrations (custom URL scheme
/// registration, system tray icons, launch-at-login shortcuts, and desktop
/// toast notifications) so concurrent tests never disturb the user's daily app.
#[must_use]
pub fn is_isolated_e2e() -> bool {
    std::env::var("FLOWY_E2E_ISOLATED")
        .ok()
        .as_deref()
        .is_some_and(|value| parse_isolated_flag(Some(value)))
}

pub fn install(brand: Brand, open_main: fn(&mut App), cx: &mut App) {
    tracing::debug!(
        target: "flowy.boot",
        stage = "shell::install",
        product = brand.product,
        "enter"
    );
    configure_brand(brand);
    cx.set_global(OpenMainHandler(open_main));
    if cx.try_global::<ShellInstalled>().is_some() {
        tracing::debug!(
            target: "flowy.boot",
            stage = "shell::install",
            "already installed on this App; updated open_main handler only"
        );
        return;
    }
    cx.set_global(ShellInstalled);
    // Defer out of `App::dispatch_action` so an active window leased via
    // `Option::take` is returned to `cx.windows` before `open_main` runs.
    // Capture the prior external foreground window before the deferred open
    // brings Flowy forward so minimizing back to tray can return focus.
    cx.on_action(|_: &ShowMainWindow, cx| {
        capture_external_foreground_before_activate();
        cx.defer(ensure_main_window);
    });
    cx.on_action(|_: &QuitApp, cx| {
        cx.quit();
    });
    cx.on_system_notification_response(|response, cx| {
        if notification_response_should_open(response.action_id.as_deref()) {
            // `gpui-pre` invokes notification response handlers directly on
            // `&mut App` without an enclosing effect cycle, so `cx.defer(...)`
            // would sit unflushed while idle. Spawning onto the foreground
            // executor runs `ensure_main_window` on the next tick inside a full
            // `AsyncApp::update` cycle (and outside any active window lease).
            cx.spawn(async move |cx| {
                cx.update(|cx| {
                    ensure_main_window(cx);
                    if let Some(handler) =
                        cx.try_global::<NotificationOpened>().map(|h| h.0)
                    {
                        handler(&response.tag, cx);
                    }
                });
            })
            .detach();
        }
    });
    cx.on_app_quit(|cx| {
        close_tray_with_app(cx);
        async {}
    })
    .detach();
    if is_isolated_e2e() || cx.is_test() {
        // Keep machine-global URL scheme registry entries and tray icons
        // untouched during isolated E2E and headless test sessions.
        set_tray_status(TrayStatus::Unavailable(
            TrayUnavailableReason::IsolatedOrTest,
        ));
        tracing::info!(
            target: "flowy.boot",
            stage = "shell::install",
            "isolated E2E or test mode: skipped URL scheme registration and tray icon"
        );
    } else {
        // Windows packages do not own a system URL handler. Keep the
        // tray, but leave existing registrations untouched.
        if !is_windows_package(brand.bundle_id) {
            cx.spawn(async move |cx| {
                let scheme = brand.url_scheme;
                tracing::debug!(
                    target: "flowy.boot",
                    stage = "shell::register_url_scheme",
                    scheme,
                    "register"
                );
                let task = cx.update(|cx| cx.register_url_scheme(scheme));
                let _ = task.await;
            })
            .detach();
        }
        match tray::build(cx) {
            Ok(handle) => {
                TRAY.with(|slot| {
                    *slot.borrow_mut() = Some(handle);
                });
                set_tray_status(TrayStatus::Available);
                tracing::debug!(
                    target: "flowy.boot",
                    stage = "shell::tray::build",
                    "tray ready"
                );
            }
            Err(error) => {
                let detail = error.to_string();
                let reason = classify_tray_error(&detail);
                set_tray_status(TrayStatus::Unavailable(reason.clone()));
                tracing::warn!(
                    target: "flowy.boot",
                    stage = "shell::tray::build",
                    %error,
                    ?reason,
                    fallbacks = ?tray_fallback_entries(),
                    "system tray unavailable; degraded to fallback entry points"
                );
                // Windows rejects a notification icon with ACCESS_DENIED when the
                // process runs at a lower integrity level than the shell. That is
                // what happens when the executable is launched from a tree whose
                // files carry a mandatory label - a sandboxed workspace, for
                // instance. The native error says nothing about this, and it cost
                // an afternoon to find once, so name the discriminator here.
                tracing::warn!(
                    target: "flowy.boot",
                    stage = "shell::tray::build",
                    hint = TRAY_UNAVAILABLE_HINT,
                    "tray unavailable: see hint"
                );
            }
        }
    }
    #[cfg(target_os = "macos")]
    if !cx.is_test() {
        open_panel_warm::schedule(cx);
    }
    tracing::debug!(
        target: "flowy.boot",
        stage = "shell::install",
        "done"
    );
}

fn set_tray_status(status: TrayStatus) {
    TRAY_STATUS.with(|slot| {
        *slot.borrow_mut() = status;
    });
}

/// Returns the structured availability status of the system tray on this thread.
#[must_use]
pub fn tray_status() -> TrayStatus {
    TRAY_STATUS.with(|slot| slot.borrow().clone())
}

/// Whether the tray icon was created on this thread.
///
/// The close button hides the window instead of quitting, so callers must
/// fall back to a real close when no tray exists to bring it back.
pub fn tray_available() -> bool {
    TRAY.with(|slot| slot.borrow().is_some())
}

/// Deterministically close and release the thread-local tray icon, if any.
///
/// Safe to call multiple times or when no tray icon was created.
pub fn close_tray() {
    TRAY.with(|slot| {
        drop(slot.borrow_mut().take());
    });
    set_tray_status(TrayStatus::Unavailable(TrayUnavailableReason::Closed));
    clear_recorded_external_foreground();
}

fn close_tray_with_app(cx: &mut App) {
    TRAY.with(|slot| {
        if let Some(tray) = slot.borrow_mut().take()
            && let Err(error) = tray.close(cx)
        {
            tracing::warn!(
                target: "flowy.boot",
                stage = "shell::close_tray",
                %error,
                "failed to close system tray icon on quit"
            );
        }
    });
    set_tray_status(TrayStatus::Unavailable(TrayUnavailableReason::Closed));
    clear_recorded_external_foreground();
}

pub fn ensure_main_window(cx: &mut App) {
    let Some(open_main) = cx.try_global::<OpenMainHandler>().map(|h| h.0)
    else {
        tracing::warn!(
            target: "flowy.boot",
            stage = "shell::ensure_main_window",
            "called before flowy_shell::install; ignoring"
        );
        return;
    };
    capture_external_foreground_before_activate();
    tracing::debug!(
        target: "flowy.boot",
        stage = "shell::ensure_main_window",
        "open_main"
    );
    open_main(cx);
}

#[cfg(test)]
mod tests {
    use super::{
        GlobalHotkeyStatus, TrayFallbackEntry, TrayStatus,
        TrayUnavailableReason, classify_tray_error, close_tray,
        global_hotkey_status, notification_response_should_open,
        parse_isolated_flag, tray_available, tray_fallback_entries,
        tray_status, tray_unavailable_hint,
    };

    #[test]
    fn parse_isolated_flag_accepts_only_explicit_truthy_values() {
        assert!(parse_isolated_flag(Some("1")));
        assert!(parse_isolated_flag(Some(" 1 ")));
        assert!(parse_isolated_flag(Some("true")));
        assert!(parse_isolated_flag(Some(" TRUE ")));
        assert!(!parse_isolated_flag(None));
        assert!(!parse_isolated_flag(Some("")));
        assert!(!parse_isolated_flag(Some("0")));
        assert!(!parse_isolated_flag(Some("false")));
        assert!(!parse_isolated_flag(Some("yes")));
    }

    #[test]
    fn notification_response_opens_on_body_click_and_open_action_only() {
        assert!(notification_response_should_open(None));
        assert!(notification_response_should_open(Some("open")));
        assert!(!notification_response_should_open(Some("dismiss")));
        assert!(!notification_response_should_open(Some("")));
        assert!(!notification_response_should_open(Some("OPEN")));
    }

    #[test]
    fn close_tray_is_safe_and_idempotent_without_active_tray() {
        close_tray();
        assert!(!tray_available());
        assert_eq!(
            tray_status(),
            TrayStatus::Unavailable(TrayUnavailableReason::Closed)
        );
        close_tray();
        assert!(!tray_available());
    }

    #[test]
    fn t7b_tray_unavailable_classification_hint_and_fallbacks_are_explicit() {
        assert_ne!(tray_unavailable_hint(), "");
        let entries = tray_fallback_entries();
        assert_eq!(
            entries,
            &[
                TrayFallbackEntry::TaskbarOrDock,
                TrayFallbackEntry::SingleInstanceRelaunchWake,
                TrayFallbackEntry::CloseButtonQuitsCleanly,
                TrayFallbackEntry::QuitShortcut,
            ]
        );

        let generic = classify_tray_error("status notifier host unreachable");
        assert_eq!(
            generic,
            TrayUnavailableReason::PlatformHostUnavailable {
                detail: "status notifier host unreachable".to_owned(),
            }
        );

        let win_denied = classify_tray_error(
            "Shell_NotifyIconW operation 0 failed (os error 5)",
        );
        #[cfg(target_os = "windows")]
        assert_eq!(
            win_denied,
            TrayUnavailableReason::WindowsLowIntegrity {
                detail: "Shell_NotifyIconW operation 0 failed (os error 5)"
                    .to_owned(),
            }
        );
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            win_denied,
            TrayUnavailableReason::PlatformHostUnavailable {
                detail: "Shell_NotifyIconW operation 0 failed (os error 5)"
                    .to_owned(),
            }
        );
    }

    #[test]
    fn t7d_global_hotkey_is_explicitly_deferred() {
        assert_eq!(global_hotkey_status(), GlobalHotkeyStatus::Deferred);
    }
}
