//! Desktop entry points, main window lifecycle, background file/shell watchers,
//! and OS task notifications.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    Action, App, AppContext as _, Bounds, Context, KeyBinding,
    KeyBindingContextPredicate, WindowAppearance, WindowBounds, WindowOptions,
    px, size,
};
use gpui_kit::base::input::{Copy, Enter};

use super::{
    FlowyApp, FocusNext, FocusPrevious, InsertIndent, NavigateBack,
    NavigateForward, OpenSearch, SignIn, ToggleDock,
};
use crate::i18n::{I18n, file_stamps};
use crate::session::SessionStore;

fn sanitize_notify_title(raw: &str) -> Option<String> {
    let collapsed = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned();
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(60).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

const CARD_TAG: &str = "task-attention:";

fn is_handled_task_notification_tag(tag: &str) -> bool {
    tag.starts_with(CARD_TAG)
        || tag.starts_with(super::notifications::AUTO_RUN_TAG_PREFIX)
}

pub(super) fn notification_target(
    tag: &str,
) -> Option<flowy_studio::AttentionNavTarget> {
    let (root, owner, card): (String, String, String) =
        serde_json::from_str(tag.strip_prefix(CARD_TAG)?).ok()?;
    Some(flowy_studio::AttentionNavTarget {
        root_session_id: root,
        owner_session_id: Some(owner),
        card_id: Some(card),
        receipt_id: None,
        event_key: None,
        fallback_title: None,
    })
}

fn turn_finished_notification_payload(
    i18n: &I18n,
    has_error: bool,
    still_busy_in_background: bool,
    session_title: Option<&str>,
) -> Option<(&'static str, String, String)> {
    if has_error {
        return Some((
            "task-error",
            i18n.t("shell.notify_task_error_title"),
            i18n.t("shell.notify_task_error_body"),
        ));
    }
    if still_busy_in_background {
        return None;
    }
    let body = match session_title.and_then(sanitize_notify_title) {
        Some(title) => {
            i18n.tf("shell.notify_task_done_named_body", &[("title", &title)])
        }
        None => i18n.t("shell.notify_task_done_body"),
    };
    Some(("task-done", i18n.t("shell.notify_task_done_title"), body))
}

impl FlowyApp {
    fn start_locale_watch(&mut self, cx: &Context<'_, Self>) {
        let Some(dir) = I18n::dev_dir() else {
            return;
        };
        let mut stamps = file_stamps(&dir);
        self.locale_watch = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let next = file_stamps(&dir);
                if next == stamps {
                    continue;
                }
                stamps = next;
                let dir = dir.clone();
                let updated = weak.update(cx, |app, cx| {
                    app.i18n.reload_dir(&dir);
                    let i18n = app.i18n.clone();
                    app.studio.update(cx, |panel, cx| {
                        panel.sync_i18n(i18n, cx);
                    });
                    let i18n = app.i18n.clone();
                    app.automation_view.update(cx, |view, cx| {
                        view.sync_i18n(i18n, cx);
                    });
                    let i18n = app.i18n.clone();
                    app.library.update(cx, |panel, cx| {
                        panel.set_i18n(i18n, cx);
                    });
                    let i18n = app.i18n.clone();
                    app.artifact_library.update(cx, |coord, cx| {
                        coord.sync_artifact_preview_locale(&i18n, cx);
                    });
                    app.sync_studio_skills(cx);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn pending_card_tag(
        &self,
        owner: &str,
        card: &str,
        cx: &App,
    ) -> Option<String> {
        let agent = &self.studio.read(cx).agent;
        let root = agent.root_session_id(owner);
        // The card may have been resolved between the observer and the UI pump.
        if !agent.root_pending_cards(&root).iter().any(|routed| {
            routed.owner_session_id == owner && routed.card.card_id() == card
        }) {
            return None;
        }
        let ids = serde_json::to_string(&(root, owner, card)).ok()?;
        Some(format!("{CARD_TAG}{ids}"))
    }

    pub(super) fn maybe_notify_card(&self, owner: &str, card: &str, cx: &App) {
        if self.screen != super::Screen::Main
            || !self.prefs.notify_browser
            || cx.active_window().is_some()
        {
            return;
        }
        if let Some(tag) = self.pending_card_tag(owner, card, cx) {
            flowy_shell::show_task_notification(
                cx,
                &tag,
                &self.t("shell.notify_task_attention_title"),
                &self.t("shell.notify_task_attention_body"),
                &self.t("shell.notify_open"),
            );
        }
    }

    pub(in crate::app) fn maybe_notify_automation_runs(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        if self.screen != super::Screen::Main {
            self.notifications.clear_pending_automation_toasts();
            return;
        }
        let account = self.automation_account_key(cx);
        let winners = self.notifications.drain_automation_toasts(
            self.store.root(),
            account.as_deref(),
            self.prefs.notify_browser,
        );
        if winners.is_empty() {
            return;
        }
        let open_label = self.t("shell.notify_open");
        for candidate in winners {
            let Some(tag) = super::notifications::format_automation_run_tag(
                &candidate.account_key,
                candidate.run_id,
            ) else {
                continue;
            };
            let (title, body) = super::notifications::automation_toast_copy(
                &self.i18n,
                candidate.kind,
            );
            flowy_shell::show_task_notification(
                cx,
                &tag,
                &title,
                &body,
                &open_label,
            );
        }
    }

    pub(super) fn open_task_notification(
        &mut self,
        tag: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != super::Screen::Main {
            return;
        }
        if let Some((tag_account, run_id)) =
            super::notifications::parse_automation_run_tag(tag)
        {
            let Some(current_account) = self.automation_account_key(cx) else {
                return;
            };
            if current_account != tag_account
                || !self.notification_account_matches(cx)
            {
                return;
            }
            if self.studio.read(cx).agent.is_initializing() {
                self.notifications.set_pending_toast_tag(tag.to_owned());
                return;
            }
            self.sync_automation_notifications(cx);
            let event_key =
                crate::notifications::NotificationItem::automation_run_key(
                    &run_id.to_string(),
                );
            self.activate_notification_by_key(&event_key, cx);
            return;
        }
        let Some(target) = notification_target(tag) else {
            return;
        };
        self.push_section(super::Section::Studio, cx);
        self.studio
            .update(cx, |panel, cx| panel.open_attention_target(target, cx));
    }

    pub(super) fn maybe_notify_turn_finished(
        &self,
        has_error: bool,
        title: Option<&str>,
        cx: &App,
    ) {
        if self.screen != super::Screen::Main
            || !self.prefs.notify_browser
            || cx.active_window().is_some()
        {
            return;
        }
        let still_busy = self.studio.read(cx).total_active_work_count() > 0;
        let Some((tag, title, body)) = turn_finished_notification_payload(
            &self.i18n, has_error, still_busy, title,
        ) else {
            return;
        };
        flowy_shell::show_task_notification(
            cx,
            tag,
            &title,
            &body,
            &self.t("shell.notify_open"),
        );
    }

    fn start_shell_watch(&mut self, cx: &Context<'_, Self>) {
        let store_root = self.store.root().to_path_buf();
        enqueue_wake_signal(flowy_shell::drain_legacy_wake_once(&store_root));
        self.shell_watch = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if weak.upgrade().is_none() {
                    break;
                }
                if enqueue_wake_signal(flowy_shell::take_wake(&store_root)) {
                    cx.update(ensure_shell_main_window);
                }
                let pending = flowy_shell::take_pending();
                if pending.is_empty() {
                    continue;
                }
                let updated = weak.update(cx, |app, cx| {
                    let open_requested = apply_deep_links(app, pending, cx);
                    cx.notify();
                    open_requested
                });
                match updated {
                    Ok(true) => cx.update(ensure_shell_main_window),
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        }));
    }
}

struct DesktopDataRoot(PathBuf);

impl gpui::Global for DesktopDataRoot {}

fn shell_key_binding<A: Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> Option<KeyBinding> {
    let predicate = match context {
        Some(expr) => match KeyBindingContextPredicate::parse(expr) {
            Ok(parsed) => Some(Rc::new(parsed)),
            Err(error) => {
                tracing::error!(
                    target: "flowy.boot",
                    keystrokes,
                    context = expr,
                    ?error,
                    "skipping invalid shell keybinding context predicate"
                );
                return None;
            }
        },
        None => None,
    };
    // `KeyBinding::new` calls `Keystroke::parse` with `os: None` and rejects
    // `secondary-`; `KeyBinding::load` resolves `secondary-` to Cmd on macOS
    // and Ctrl on Windows/Linux using `cx.platform_info().os`.
    match KeyBinding::load(
        keystrokes,
        Box::new(action),
        predicate,
        false,
        None,
        cx,
    ) {
        Ok(binding) => Some(binding),
        Err(error) => {
            tracing::error!(
                target: "flowy.boot",
                keystrokes,
                ?context,
                ?error,
                "skipping invalid shell keybinding"
            );
            None
        }
    }
}

fn global_key_bindings(cx: &App) -> Vec<KeyBinding> {
    [
        Some(KeyBinding::new("enter", SignIn, Some("Login"))),
        // The composer submits on Enter; Shift+Enter reaches the editor's own
        // Enter action, which keeps inserting newlines.
        Some(KeyBinding::new(
            "enter",
            flowy_studio::SubmitComposer,
            Some("Input"),
        )),
        Some(KeyBinding::new(
            "shift-enter",
            Enter {
                secondary: false,
                shift: true,
            },
            Some("Input"),
        )),
        // Tab moves focus instead of inserting an indent in a field.
        Some(KeyBinding::new("tab", FocusNext, Some("Input"))),
        Some(KeyBinding::new("shift-tab", FocusPrevious, Some("Input"))),
        Some(KeyBinding::new("tab", FocusNext, None)),
        Some(KeyBinding::new("shift-tab", FocusPrevious, None)),
        // Registered after the two above, at the same depth, so it wins:
        // same-depth bindings resolve last-registered-first. The outer key
        // context of a multi-line field sits on an ancestor and therefore
        // loses to the editor's own "Input", which is why this cannot live
        // there. The handler moves focus itself when no multi-line field holds
        // it, so single-line fields keep their old behaviour.
        Some(KeyBinding::new("tab", InsertIndent, Some("Input"))),
        // Cursor / VS Code: toggle primary side bar (`Cmd+B` on macOS, `Ctrl+B` on Windows/Linux)
        shell_key_binding("secondary-b", ToggleDock, None, cx),
        // Cursor / VS Code: navigate back / forward
        Some(KeyBinding::new("ctrl--", NavigateBack, None)),
        Some(KeyBinding::new("alt-left", NavigateBack, None)),
        shell_key_binding("secondary-[", NavigateBack, None, cx),
        Some(KeyBinding::new("ctrl-shift--", NavigateForward, None)),
        Some(KeyBinding::new("alt-right", NavigateForward, None)),
        shell_key_binding("secondary-]", NavigateForward, None, cx),
        // Global quick search (`Cmd/Ctrl+K` and `Cmd/Ctrl+Shift+F`), also reachable from inputs.
        shell_key_binding("secondary-k", OpenSearch, None, cx),
        shell_key_binding("secondary-k", OpenSearch, Some("Input"), cx),
        shell_key_binding("secondary-shift-f", OpenSearch, None, cx),
        shell_key_binding("secondary-shift-f", OpenSearch, Some("Input"), cx),
        // Keep the platform's quit shortcut available without a tray icon.
        shell_key_binding("secondary-q", flowy_shell::QuitApp, None, cx),
        // Window text selection copy. `Input` has its own Copy at a deeper
        // context, so a focused field still copies its caret selection first.
        shell_key_binding("secondary-c", Copy, None, cx),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn run(cx: &mut App, data_root: PathBuf) {
    cx.set_global(DesktopDataRoot(data_root));
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "enter"
    );
    cx.set_app_identity(crate::brand::bundle_id(), crate::brand::product());
    // GPUI Kit owns the editing keymap: it registers backspace/arrow/enter/tab
    // bindings for the `"Input"` key context its inputs render with. Install it
    // first so the app's own bindings win at the same context depth.
    gpui_kit::base::init(cx);
    flowy_ui::init_system_fonts(cx);
    let motion_policy = flowy_ui::desktop_motion_policy();
    flowy_ui::install_scrollbar_motion(cx, motion_policy);
    let bindings = global_key_bindings(cx);
    cx.bind_keys(bindings);
    cx.set_reduce_motion(motion_policy == flowy_ui::MotionPolicy::Reduced);
    flowy_ui::install_initial_tab_focus(cx).detach();
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "→ shell::install"
    );
    install_shell(cx);
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "→ open_main_window"
    );
    ensure_shell_main_window(cx);
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "done (window open + activated)"
    );
}

fn open_main_window(cx: &mut App) -> Option<gpui::WindowHandle<FlowyApp>> {
    tracing::debug!(
        target: "flowy.boot",
        stage = "open_main_window",
        "enter"
    );
    let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(gpui::SharedString::from(crate::brand::product())),
            appears_transparent: true,
            #[cfg(target_os = "macos")]
            traffic_light_position: Some(gpui::point(px(14.), px(16.))),
            #[cfg(not(target_os = "macos"))]
            traffic_light_position: None,
        }),
        #[cfg(target_os = "linux")]
        window_decorations: Some(gpui::WindowDecorations::Client),
        window_min_size: Some(size(px(900.), px(640.))),
        ..WindowOptions::default()
    };
    let store = SessionStore::new(cx.global::<DesktopDataRoot>().0.clone());
    tracing::debug!(
        target: "flowy.boot",
        stage = "open_main_window::SessionStore::new",
        root = %store.root().display(),
        "session store"
    );
    let window = match cx.open_window(options, |window, cx| {
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        tracing::debug!(
            target: "flowy.boot",
            stage = "open_main_window::open_window",
            dark,
            "→ FlowyApp::new"
        );
        cx.new(|cx| FlowyApp::new(store, dark, window, cx))
    }) {
        Ok(window) => window,
        Err(error) => {
            tracing::error!(
                target: "flowy.boot",
                stage = "open_main_window::open_window",
                ?error,
                "failed to open main window; quitting application"
            );
            cx.quit();
            return None;
        }
    };
    bind_shell_main_window(window, cx);
    window
        .update(cx, |app, window, cx| {
            let weak_app = cx.entity().downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let is_login = weak_app
                    .read_with(cx, |app, _| app.screen == super::Screen::Login)
                    .unwrap_or(false);
                handle_main_window_close(is_login, window, cx);
                false
            });
            app.apply_appearance(window, cx);
            app.start_locale_watch(cx);
            app.start_shell_watch(cx);
            let subscription =
                cx.observe_window_appearance(window, |app, window, cx| {
                    app.apply_appearance(window, cx);
                    cx.notify();
                });
            app.subscriptions.push(subscription);
            apply_pending_deep_links(app, cx);
            tracing::debug!(
                target: "flowy.boot",
                stage = "open_main_window",
                ?app.screen,
                "post-open hooks done"
            );
        })
        .ok();
    Some(window)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseDisposition {
    Quit,
    HideApp,
    MinimizeWindow,
}

const fn decide_close_disposition(
    is_login: bool,
    tray_available: bool,
    is_macos: bool,
) -> CloseDisposition {
    if is_login || !tray_available {
        CloseDisposition::Quit
    } else if is_macos {
        CloseDisposition::HideApp
    } else {
        CloseDisposition::MinimizeWindow
    }
}

/// Shared close behavior for both OS `WM_CLOSE`/close triggers and the custom
/// window caption bar's close button:
/// - Login screen or no tray icon: quit cleanly.
/// - macOS with tray icon: hide the application (`cx.hide()`) so Dock/tray
///   re-activation restores cleanly without an orphaned minimized tile.
/// - Windows/Linux with tray icon: minimize (`window.minimize_window()`), since
///   `gpui-pre` has no `Window::set_visible`.
pub(super) fn handle_main_window_close(
    is_login: bool,
    window: &gpui::Window,
    cx: &App,
) {
    match decide_close_disposition(
        is_login,
        flowy_shell::tray_available(),
        cfg!(target_os = "macos"),
    ) {
        CloseDisposition::Quit => cx.quit(),
        CloseDisposition::HideApp => cx.hide(),
        CloseDisposition::MinimizeWindow => window.minimize_window(),
    }
}

/// Per-`App` main window lifecycle tracker stored as a GPUI `Global` so each
/// desktop process (and each isolated `#[gpui::test]` `App`) owns its own
/// handle, close watcher, and panic-safe opening re-entrancy guard.
#[derive(Default)]
struct ShellMainWindow {
    handle: Option<gpui::WindowHandle<FlowyApp>>,
    opening: Arc<AtomicBool>,
    close_watcher_installed: bool,
}

impl gpui::Global for ShellMainWindow {}

struct OpeningMainWindowGuard(Arc<AtomicBool>);

impl Drop for OpeningMainWindowGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn ensure_window_close_watcher(cx: &mut App) {
    if !cx.has_global::<ShellMainWindow>() {
        cx.set_global(ShellMainWindow::default());
    }
    if cx.global::<ShellMainWindow>().close_watcher_installed {
        return;
    }
    cx.global_mut::<ShellMainWindow>().close_watcher_installed = true;
    cx.on_window_closed(|cx, closed_id| {
        if cx.has_global::<ShellMainWindow>() {
            let state = cx.global_mut::<ShellMainWindow>();
            if state
                .handle
                .is_some_and(|bound| bound.window_id() == closed_id)
            {
                state.handle = None;
            }
        }
    })
    .detach();
}

fn bind_shell_main_window(window: gpui::WindowHandle<FlowyApp>, cx: &mut App) {
    ensure_window_close_watcher(cx);
    cx.global_mut::<ShellMainWindow>().handle = Some(window);
}

fn existing_main_window(cx: &mut App) -> Option<gpui::WindowHandle<FlowyApp>> {
    // `cx.windows()` reads GPUI's window-id keys, which remain present even
    // while an active window is temporarily leased out by `Option::take` inside
    // `window.update(...)`. Never use `window.update().is_ok()` as a liveness
    // check, because re-entrant callers (such as tray `Show` on an active
    // window) hit a lease error on a live window.
    let live_windows = cx.windows();
    let bound = cx
        .try_global::<ShellMainWindow>()
        .and_then(|state| state.handle);
    if let Some(window) = bound
        && live_windows
            .iter()
            .any(|live| live.window_id() == window.window_id())
    {
        return Some(window);
    }
    let found = live_windows
        .into_iter()
        .find_map(|live| live.downcast::<FlowyApp>());
    if let Some(window) = found {
        bind_shell_main_window(window, cx);
    }
    found
}

fn try_acquire_opening_guard(cx: &mut App) -> Option<OpeningMainWindowGuard> {
    ensure_window_close_watcher(cx);
    let flag = Arc::clone(&cx.global::<ShellMainWindow>().opening);
    flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| OpeningMainWindowGuard(flag))
}

pub(super) fn install_shell(cx: &mut App) {
    flowy_shell::on_notification_opened(
        |tag, cx| {
            if is_handled_task_notification_tag(tag)
                && let Some(window) = existing_main_window(cx)
            {
                let _ = window.update(cx, |app, _, cx| {
                    app.open_task_notification(tag, cx);
                });
            }
        },
        cx,
    );
    flowy_shell::install(
        flowy_shell::Brand {
            product: crate::brand::product(),
            bundle_id: crate::brand::bundle_id(),
            url_scheme: crate::brand::url_scheme(),
            logo_png: crate::brand::logo_png(),
        },
        |cx| {
            ensure_shell_main_window(cx);
        },
        cx,
    );
}

fn ensure_shell_main_window(cx: &mut App) {
    ensure_window_close_watcher(cx);
    if let Some(window) = existing_main_window(cx) {
        if window
            .update(cx, |_app, window, _cx| {
                // gpui-pre has no `set_visible`; bringing the live window to
                // the front (or unhiding on macOS via `cx.activate(true)`) is
                // sufficient.
                window.activate_window();
            })
            .is_ok()
        {
            cx.activate(true);
        } else {
            // Window is alive in `cx.windows()` but currently leased out by an
            // enclosing `window.update(...)` frame; defer activation instead of
            // spawning a duplicate window.
            cx.defer(move |cx| {
                let _ = window.update(cx, |_app, window, _cx| {
                    window.activate_window();
                });
                cx.activate(true);
            });
        }
        return;
    }
    let Some(_guard) = try_acquire_opening_guard(cx) else {
        tracing::debug!(
            target: "flowy.boot",
            stage = "ensure_shell_main_window",
            "open_main_window already in progress; skipping duplicate"
        );
        return;
    };
    if open_main_window(cx).is_some() {
        cx.activate(true);
    }
}

fn enqueue_wake_signal(signal: Option<flowy_shell::WakeSignal>) -> bool {
    let Some(signal) = signal else {
        return false;
    };
    if !signal.urls.is_empty() {
        flowy_shell::enqueue_urls(signal.urls);
    }
    true
}

fn apply_deep_links(
    app: &mut FlowyApp,
    urls: Vec<String>,
    cx: &mut Context<'_, FlowyApp>,
) -> bool {
    let mut open_requested = false;
    for url in urls {
        match flowy_shell::parse_deep_link(&url) {
            Some(flowy_shell::DeepLink::Invite { code }) => {
                app.receive_invite_code(code, cx);
                open_requested = true;
            }
            Some(flowy_shell::DeepLink::Open) => {
                open_requested = true;
            }
            None => {}
        }
    }
    open_requested
}

fn apply_pending_deep_links(
    app: &mut FlowyApp,
    cx: &mut Context<'_, FlowyApp>,
) {
    let pending = flowy_shell::take_pending();
    if !pending.is_empty() {
        let _ = apply_deep_links(app, pending, cx);
    }
}

#[cfg(test)]
mod wake_tests {
    use super::{Duration, apply_pending_deep_links};
    use crate::app::{Screen, state::ActiveDialog, test_support};
    use gpui::AppContext as _;

    #[gpui::test]
    fn legacy_wake_request_enters_deep_link_chain_once_and_hot_loop_ignores_it(
        cx: &gpui::TestAppContext,
    ) {
        flowy_shell::configure_brand(flowy_shell::Brand {
            product: crate::brand::product(),
            bundle_id: crate::brand::bundle_id(),
            url_scheme: crate::brand::url_scheme(),
            logo_png: crate::brand::logo_png(),
        });
        let _ = flowy_shell::take_pending();

        let root = test_support::test_root("legacy-wake");
        let wake_file = root.join("wake.request");
        let scheme = crate::brand::url_scheme();
        std::fs::write(
            &wake_file,
            format!("{scheme}://invite/LEGACY_COLD_1\n"),
        )
        .expect("write legacy wake.request");

        let (app, mut vcx) =
            test_support::open_sized_app(cx, &root, 1280., 820.);
        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.update(cx, |ota, _| ota.set_checked(true));
                app.start_shell_watch(cx);
                apply_pending_deep_links(app, cx);
            });
        });
        vcx.run_until_parked();

        assert!(
            !flowy_core::fs::exists(&wake_file).unwrap_or(false),
            "startup drain_legacy_wake_once must consume wake.request"
        );
        assert_eq!(
            flowy_shell::take_pending(),
            Vec::<String>::new(),
            "apply_pending_deep_links must drain enqueued legacy URLs"
        );
        vcx.read_entity(&app, |app, cx| {
            assert_eq!(
                app.settings.read(cx).invite_inbound_code(),
                Some("LEGACY_COLD_1")
            );
            assert_eq!(app.active_dialog, ActiveDialog::Invite);
        });

        // Write another legacy wake.request after startup and tick the 250ms
        // shell watch hot loop: take_wake must NOT scan data_root or consume it.
        std::fs::write(
            &wake_file,
            format!("{scheme}://invite/IGNORED_BY_HOT_LOOP\n"),
        )
        .expect("write post-boot wake.request");
        vcx.background_executor
            .advance_clock(Duration::from_millis(300));
        vcx.run_until_parked();

        assert!(
            flowy_core::fs::exists(&wake_file).unwrap_or(false),
            "250ms hot loop must leave legacy wake.request untouched"
        );
        assert_eq!(flowy_shell::take_wake(&root), None);
        assert_eq!(flowy_shell::take_pending(), Vec::<String>::new());
        vcx.read_entity(&app, |app, cx| {
            assert_eq!(
                app.settings.read(cx).invite_inbound_code(),
                Some("LEGACY_COLD_1")
            );
        });

        drop(app);
        vcx.run_until_parked();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn global_shell_key_bindings_resolve_secondary_cross_platform(
        cx: &gpui::TestAppContext,
    ) {
        let bindings = cx.read(super::global_key_bindings);
        assert!(
            bindings.len() >= 15,
            "expected all global shell bindings to load cleanly"
        );
        let mac = gpui::Keystroke::parse_with_os(
            "secondary-b",
            gpui::OperatingSystem::Mac,
        )
        .expect("macOS secondary-b");
        assert!(mac.modifiers.platform && !mac.modifiers.control);
        assert_eq!(mac.key, "b");

        let win = gpui::Keystroke::parse_with_os(
            "secondary-b",
            gpui::OperatingSystem::Windows,
        )
        .expect("Windows secondary-b");
        assert!(win.modifiers.control && !win.modifiers.platform);
        assert_eq!(win.key, "b");

        let mac_back = gpui::Keystroke::parse_with_os(
            "secondary-[",
            gpui::OperatingSystem::Mac,
        )
        .expect("macOS secondary-[");
        assert!(mac_back.modifiers.platform && !mac_back.modifiers.control);
        assert_eq!(mac_back.key, "[");
    }
}

#[cfg(test)]
mod notify_tests {
    use super::{
        I18n, sanitize_notify_title, turn_finished_notification_payload,
    };
    use crate::i18n::Locale;

    #[test]
    fn sanitize_notify_title_collapses_whitespace_and_truncates() {
        assert_eq!(sanitize_notify_title("  \n\t "), None);
        assert_eq!(
            sanitize_notify_title("hello\n  world "),
            Some("hello world".to_owned())
        );
        let long = "a".repeat(80);
        let clipped = sanitize_notify_title(&long).unwrap();
        assert_eq!(clipped.chars().count(), 61);
        assert!(clipped.ends_with('…'));
    }

    #[test]
    fn turn_notification_payload_suppresses_busy_completion_and_preserves_errors()
     {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        let (tag, title, _) =
            turn_finished_notification_payload(&i18n, true, true, Some("天气"))
                .unwrap();
        assert_eq!(tag, "task-error");
        assert_eq!(title, "任务遇到中断");

        assert!(
            turn_finished_notification_payload(
                &i18n,
                false,
                true,
                Some("天气"),
            )
            .is_none()
        );

        let (tag, title, body) = turn_finished_notification_payload(
            &i18n,
            false,
            false,
            Some("深圳天气"),
        )
        .unwrap();
        assert_eq!(tag, "task-done");
        assert_eq!(title, "任务已完成");
        assert!(body.contains("深圳天气"));
        assert!(body.contains("Flowy"));

        i18n.set_locale(Locale::En);
        let (tag, title, body) = turn_finished_notification_payload(
            &i18n,
            false,
            false,
            Some("Weather"),
        )
        .unwrap();
        assert_eq!(tag, "task-done");
        assert_eq!(title, "Task complete");
        assert!(body.contains("Weather"));
        assert!(body.contains("Flowy"));
    }

    #[gpui::test]
    fn closed_window_automation_toast_click_reopens_single_window_and_opens_exact_run(
        cx: &gpui::TestAppContext,
    ) {
        use flowy_automation::{
            Access, Action, Automation, AutomationId, AutomationStore, Run,
            RunStatus, schedule::TriggerSpec,
        };
        use flowy_studio::AutomationView;
        use gpui::SystemNotificationResponse;

        let root = crate::app::test_support::test_root(
            "p06b-closed-window-toast-reopen",
        );
        let dir_a = root.join("A");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::write(dir_a.join("测试记录.md"), "离线重试仍然失败（A-472）")
            .unwrap();
        let session = flowy_auth::Session {
            access_token: "test-token".into(),
            email: "toast-reopen@example.com".into(),
            display_name: "test".into(),
            user_id: Some(77),
        };
        let acct = crate::app::verified_account_key(&session).unwrap();
        crate::session::SessionStore::new(root.clone())
            .save(&session)
            .unwrap();

        cx.update(|cx| {
            cx.set_app_identity(
                crate::brand::bundle_id(),
                crate::brand::product(),
            );
            cx.set_global(super::DesktopDataRoot(root.clone()));
            super::install_shell(cx);
        });

        // Open initial window, seed a fixed reminder run, then close the window
        // cleanly so 0 windows remain open (tray-resident / closed state).
        let (app, mut vcx) =
            crate::app::test_support::open_sized_app(cx, &root, 960., 680.);
        let first_window = cx
            .read(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|w| w.downcast::<crate::app::FlowyApp>())
            })
            .expect("initial FlowyApp window");
        cx.update(|cx| super::bind_shell_main_window(first_window, cx));
        {
            let deadline = std::time::Instant::now()
                + flowy_core::test_wait_timeout(
                    std::time::Duration::from_secs(10),
                );
            let agent = app
                .read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());
            while agent.is_initializing() {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
                crate::app::test_support::settle_frames(&mut vcx);
            }
        }

        let (task_id, run_id) = app.update(&mut vcx, |app, cx| {
            app.stop_automation_runtime(cx);
            let baseline =
                i64::try_from(app.notifications.inbox_mut().baseline_ms())
                    .unwrap();
            let agent = app.studio.read(cx).agent.clone();
            let conv = agent.create_router_session().unwrap();
            let ws = app.studio.update(cx, |panel, cx| {
                panel.open_session(&conv, cx);
                panel.bind_draft_workspace(&dir_a, cx).unwrap()
            });
            let scope = flowy_agent::TurnScope::project(None, ws);
            let owner_key = agent.automation_executor().account_key().unwrap();
            let store = AutomationStore::open(
                &crate::app::runtime::automation_runtime::automation_store_path(
                    &root,
                    Some(&acct),
                ),
            )
            .unwrap();
            store.bind_host(&owner_key).unwrap();
            let task = Automation {
                id: AutomationId::generate(),
                owner_key: Some(owner_key),
                conversation_id: conv,
                title: "Closed Window Reminder".into(),
                action: Action::Reminder {
                    text: "Wake up".into(),
                },
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: baseline + 100,
                },
                access: Access::Read,
                enabled: false,
                paused_reason: None,
                grant: None,
                next_run_at_ms: None,
                created_at_ms: baseline + 100,
                updated_at_ms: baseline + 100,
                context_scope_json: Some(
                    serde_json::to_string(&scope).unwrap(),
                ),
            };
            store.save(&task).unwrap();
            let mut run = Run::started(task.id, baseline + 100);
            run.status = RunStatus::Succeeded;
            run.finished_at_ms = Some(baseline + 105);
            run.scheduled_at_ms = Some(baseline + 100);
            run.output = Some("A-472".into());
            store.save_run(&run).unwrap();
            drop(store);
            app.start_automation(cx);
            app.load_account_notifications(cx);
            (task.id, run.id)
        });
        crate::app::test_support::settle_frames(&mut vcx);

        let tag =
            crate::app::notifications::format_automation_run_tag(&acct, run_id)
                .unwrap();

        // Close the main window completely (0 live windows).
        drop(app);
        vcx.update(|window, _cx| window.remove_window());
        vcx.run_until_parked();
        assert_eq!(cx.read(|cx| cx.windows().len()), 0);

        // Simulate Windows Toast click while closed:
        // ensure_main_window -> open_main_window -> NotificationOpened -> open_task_notification.
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: tag.into(),
            action_id: Some("open".into()),
        });
        cx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.windows().len()),
            1,
            "toast click while closed must reopen exactly one main window"
        );
        let reopened = cx
            .read(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|w| w.downcast::<crate::app::FlowyApp>())
            })
            .expect("reopened main FlowyApp window");
        let mut reopened_vcx =
            gpui::VisualTestContext::from_window(reopened.into(), cx);
        reopened
            .update(&mut reopened_vcx, |app, _, cx| {
                app.cloud_sync.update(
                    cx,
                    crate::app::runtime::cloud_sync::CloudSyncRuntime::reset,
                );
            })
            .unwrap();
        let reopen_deadline = std::time::Instant::now()
            + flowy_core::test_wait_timeout(std::time::Duration::from_secs(10));
        loop {
            reopened_vcx
                .executor()
                .advance_clock(std::time::Duration::from_millis(50));
            crate::app::test_support::settle_frames(&mut reopened_vcx);
            let done = reopened
                .read_with(&reopened_vcx, |app, cx| {
                    !app.studio.read(cx).agent.is_initializing()
                        && app.automation_view.read(cx).test_page().is_some_and(
                            |p| p.view == AutomationView::Run(run_id),
                        )
                })
                .unwrap_or(false);
            if done {
                break;
            }
            if std::time::Instant::now() >= reopen_deadline {
                let diag = reopened
                    .read_with(&reopened_vcx, |app, cx| {
                        format!(
                            "screen={:?} section={:?} init={} unread={} page={:?}",
                            app.screen,
                            app.section,
                            app.studio.read(cx).agent.is_initializing(),
                            app.notifications.unread_count(),
                            app.automation_view
                                .read(cx)
                                .test_page()
                                .map(|p| p.view)
                        )
                    })
                    .unwrap_or_else(|e| format!("read_err={e:?}"));
                panic!(
                    "timed out waiting for reopened window to land on exact run detail: {diag}"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        reopened
            .read_with(&reopened_vcx, |app, cx| {
                assert_eq!(app.section, crate::app::Section::Automation);
                let page = app.automation_view.read(cx).test_page().unwrap();
                assert_eq!(page.view, AutomationView::Run(run_id));
                assert_eq!(page.runs.len(), 1);
                assert_eq!(page.runs[0].id, run_id);
                assert_eq!(app.notifications.unread_count(), 0);
                let service = app.automations.read(cx).service().unwrap();
                assert_eq!(service.history(task_id, 5).unwrap().len(), 1);
            })
            .unwrap();

        reopened_vcx.update(|window, _cx| window.remove_window());
        reopened_vcx.run_until_parked();
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::{
        CloseDisposition, DesktopDataRoot, ShellMainWindow,
        bind_shell_main_window, decide_close_disposition,
        ensure_shell_main_window, try_acquire_opening_guard,
    };
    use crate::app::{FlowyApp, test_support};

    fn test_brand() -> flowy_shell::Brand {
        flowy_shell::Brand {
            product: crate::brand::product(),
            bundle_id: crate::brand::bundle_id(),
            url_scheme: crate::brand::url_scheme(),
            logo_png: crate::brand::logo_png(),
        }
    }

    struct ShellOpenCalls(usize);
    impl gpui::Global for ShellOpenCalls {}

    fn record_shell_open_call(cx: &mut gpui::App) {
        cx.global_mut::<ShellOpenCalls>().0 += 1;
    }

    #[test]
    fn close_disposition_truth_table_covers_all_eight_combinations() {
        let cases = [
            (true, true, true, CloseDisposition::Quit),
            (true, true, false, CloseDisposition::Quit),
            (true, false, true, CloseDisposition::Quit),
            (true, false, false, CloseDisposition::Quit),
            (false, false, true, CloseDisposition::Quit),
            (false, false, false, CloseDisposition::Quit),
            (false, true, true, CloseDisposition::HideApp),
            (false, true, false, CloseDisposition::MinimizeWindow),
        ];
        for (is_login, tray_available, is_macos, expected) in cases {
            assert_eq!(
                decide_close_disposition(is_login, tray_available, is_macos),
                expected,
                "case is_login={is_login}, tray_available={tray_available}, is_macos={is_macos}"
            );
        }
    }

    #[gpui::test]
    fn opening_guard_blocks_reentrancy_and_releases_on_drop(
        cx: &gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let guard = try_acquire_opening_guard(cx)
                .expect("first opening guard must succeed");
            assert!(
                try_acquire_opening_guard(cx).is_none(),
                "re-entrant opening guard must be rejected while held"
            );
            drop(guard);
            assert!(
                try_acquire_opening_guard(cx).is_some(),
                "opening guard must release cleanly on drop"
            );
        });
    }

    #[gpui::test]
    fn shell_install_is_idempotent_and_notification_routing_and_pre_install_are_safe(
        cx: &gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(ShellOpenCalls(0));
            // Calling ensure_main_window before install must be a safe no-op.
            flowy_shell::ensure_main_window(cx);
            assert_eq!(cx.global::<ShellOpenCalls>().0, 0);

            let brand = test_brand();
            flowy_shell::install(brand, record_shell_open_call, cx);
            flowy_shell::install(brand, record_shell_open_call, cx);
            cx.dispatch_action(&flowy_shell::ShowMainWindow);
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ShellOpenCalls>().0),
            1,
            "installing twice on the same App must register ShowMainWindow once"
        );

        cx.simulate_system_notification_response(
            gpui::SystemNotificationResponse {
                tag: "task-done".into(),
                action_id: None,
            },
        );
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ShellOpenCalls>().0),
            2,
            "notification body click (action_id = None) must trigger open_main"
        );

        cx.simulate_system_notification_response(
            gpui::SystemNotificationResponse {
                tag: "task-done".into(),
                action_id: Some("open".into()),
            },
        );
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ShellOpenCalls>().0),
            3,
            "notification 'open' action must trigger open_main"
        );

        cx.simulate_system_notification_response(
            gpui::SystemNotificationResponse {
                tag: "task-done".into(),
                action_id: Some("dismiss".into()),
            },
        );
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.global::<ShellOpenCalls>().0),
            3,
            "unrelated notification action must not trigger open_main"
        );
    }

    #[gpui::test]
    fn tray_show_while_main_window_active_keeps_single_window(
        cx: &gpui::TestAppContext,
    ) {
        let root = test_support::test_root("tray-show-active");
        cx.update(|cx| {
            cx.set_global(DesktopDataRoot(root.clone()));
        });
        let (app, mut vcx) =
            test_support::open_sized_app(cx, &root, 1280., 820.);
        let main_window = cx
            .read(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|w| w.downcast::<FlowyApp>())
            })
            .expect("main FlowyApp window");
        vcx.update(|window, cx| {
            bind_shell_main_window(main_window, cx);
            flowy_shell::install(test_brand(), ensure_shell_main_window, cx);
            window.activate_window();
        });
        vcx.run_until_parked();
        assert_eq!(
            cx.read(|cx| cx.active_window().map(|w| w.window_id())),
            Some(main_window.window_id()),
            "precondition: main window must be active before dispatching ShowMainWindow"
        );

        for _ in 0..3 {
            cx.update(|cx| {
                cx.dispatch_action(&flowy_shell::ShowMainWindow);
            });
            vcx.run_until_parked();
        }
        // Directly exercise Layer 2: synchronous re-entry while the live window
        // is leased out by `window.update(...)`.
        vcx.update(|_window, cx| {
            ensure_shell_main_window(cx);
        });
        vcx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.windows().len()),
            1,
            "ShowMainWindow while active must never spawn duplicate windows"
        );
        assert_eq!(
            cx.read(|cx| cx
                .try_global::<ShellMainWindow>()
                .and_then(|state| state.handle)
                .map(|handle| handle.window_id())),
            Some(main_window.window_id())
        );

        drop(app);
        vcx.update(|window, _cx| window.remove_window());
        vcx.run_until_parked();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn closed_main_window_clears_binding_and_show_action_reopens_cleanly(
        cx: &gpui::TestAppContext,
    ) {
        let root = test_support::test_root("tray-show-reopen");
        cx.update(|cx| {
            cx.set_global(DesktopDataRoot(root.clone()));
        });
        let (app, mut vcx) =
            test_support::open_sized_app(cx, &root, 1280., 820.);
        let first_window = cx
            .read(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|w| w.downcast::<FlowyApp>())
            })
            .expect("initial FlowyApp window");
        cx.update(|cx| {
            bind_shell_main_window(first_window, cx);
            flowy_shell::install(test_brand(), ensure_shell_main_window, cx);
        });
        drop(app);
        vcx.update(|window, _cx| window.remove_window());
        vcx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.windows().len()),
            0,
            "closing main window must leave zero open windows"
        );
        assert_eq!(
            cx.read(|cx| cx
                .try_global::<ShellMainWindow>()
                .and_then(|state| state.handle)
                .map(|handle| handle.window_id())),
            None,
            "on_window_closed must clear ShellMainWindow handle"
        );

        cx.update(|cx| {
            cx.dispatch_action(&flowy_shell::ShowMainWindow);
        });
        cx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.windows().len()),
            1,
            "ShowMainWindow after close must reopen exactly one main window"
        );
        let reopened = cx
            .read(|cx| {
                cx.try_global::<ShellMainWindow>()
                    .and_then(|state| state.handle)
            })
            .expect("reopened FlowyApp window must be bound");
        assert_ne!(reopened.window_id(), first_window.window_id());

        cx.update(|cx| {
            let _ = reopened.update(cx, |_, window, _| window.remove_window());
        });
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&root);
    }
}
