//! Desktop shell lifecycle: deep link, tray, notify, autostart.

mod autostart;
mod deep_link;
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
    cx.on_action(|_: &ShowMainWindow, cx| {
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
                tracing::debug!(
                    target: "flowy.boot",
                    stage = "shell::tray::build",
                    "tray ready"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.boot",
                    stage = "shell::tray::build",
                    %error,
                    "system tray unavailable"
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
        close_tray, notification_response_should_open, parse_isolated_flag,
        tray_available,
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
        close_tray();
        assert!(!tray_available());
    }
}
