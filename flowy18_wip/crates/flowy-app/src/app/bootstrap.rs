//! Desktop entry points, main window lifecycle, background file/shell watchers,
//! and OS task notifications.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use gpui::{
    Action, App, AppContext as _, Bounds, Context, KeyBinding,
    KeyBindingContextPredicate, WindowAppearance, WindowBounds, WindowOptions,
    px, size,
};
use gpui_kit::base::input::Enter;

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

fn turn_finished_notification_payload(
    i18n: &I18n,
    needs_attention: bool,
    has_error: bool,
    still_busy_in_background: bool,
    session_title: Option<&str>,
) -> Option<(&'static str, String, String)> {
    if needs_attention {
        return Some((
            "task-attention",
            i18n.t("shell.notify_task_attention_title"),
            i18n.t("shell.notify_task_attention_body"),
        ));
    }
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
    pub(super) fn start_locale_watch(&mut self, cx: &Context<'_, Self>) {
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
                    app.library.update(cx, |panel, cx| {
                        panel.set_i18n(i18n, cx);
                    });
                    app.sync_artifact_preview_locale(cx);
                    app.sync_studio_skills(cx);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn maybe_notify_turn_finished(&self, cx: &Context<'_, Self>) {
        if !self.prefs.notify_browser || cx.active_window().is_some() {
            return;
        }
        let studio = self.studio.read(cx);
        let needs_attention =
            studio.agent.list_sessions().iter().any(|session| {
                studio.agent.session_needs_attention(&session.id)
            });
        let has_error = matches!(
            studio.agent.turn_status(),
            flowy_agent::TurnStatus::Error { .. }
        );
        let still_busy = studio.total_active_work_count() > 0;
        let session_title = studio.agent.session_title();
        let Some((tag, title, body)) = turn_finished_notification_payload(
            &self.i18n,
            needs_attention,
            has_error,
            still_busy,
            Some(&session_title),
        ) else {
            return;
        };
        let open = self.t("shell.notify_open");
        flowy_shell::show_task_notification(cx, tag, &title, &body, &open);
    }

    pub(super) fn start_shell_watch(&mut self, cx: &Context<'_, Self>) {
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
) -> KeyBinding {
    let predicate = context.map(|expr| {
        Rc::new(
            KeyBindingContextPredicate::parse(expr)
                .expect("valid keybinding context predicate"),
        )
    });
    // `KeyBinding::new` calls `Keystroke::parse` with `os: None` and rejects
    // `secondary-`; `KeyBinding::load` resolves `secondary-` to Cmd on macOS
    // and Ctrl on Windows/Linux using `cx.platform_info().os`.
    KeyBinding::load(keystrokes, Box::new(action), predicate, false, None, cx)
        .expect("valid shell keybinding")
}

fn global_key_bindings(cx: &App) -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("enter", SignIn, Some("Login")),
        // The composer submits on Enter; Shift+Enter reaches the editor's own
        // Enter action, which keeps inserting newlines.
        KeyBinding::new("enter", flowy_studio::SubmitComposer, Some("Input")),
        KeyBinding::new(
            "shift-enter",
            Enter {
                secondary: false,
                shift: true,
            },
            Some("Input"),
        ),
        // Tab moves focus instead of inserting an indent in a field.
        KeyBinding::new("tab", FocusNext, Some("Input")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("Input")),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        // Registered after the two above, at the same depth, so it wins:
        // same-depth bindings resolve last-registered-first. The outer key
        // context of a multi-line field sits on an ancestor and therefore
        // loses to the editor's own "Input", which is why this cannot live
        // there. The handler moves focus itself when no multi-line field holds
        // it, so single-line fields keep their old behaviour.
        KeyBinding::new("tab", InsertIndent, Some("Input")),
        // Cursor / VS Code: toggle primary side bar (`Cmd+B` on macOS, `Ctrl+B` on Windows/Linux)
        shell_key_binding("secondary-b", ToggleDock, None, cx),
        // Cursor / VS Code: navigate back / forward
        KeyBinding::new("ctrl--", NavigateBack, None),
        KeyBinding::new("alt-left", NavigateBack, None),
        shell_key_binding("secondary-[", NavigateBack, None, cx),
        KeyBinding::new("ctrl-shift--", NavigateForward, None),
        KeyBinding::new("alt-right", NavigateForward, None),
        shell_key_binding("secondary-]", NavigateForward, None, cx),
        // Global quick search (`Cmd/Ctrl+K` and `Cmd/Ctrl+Shift+F`), also reachable from inputs.
        shell_key_binding("secondary-k", OpenSearch, None, cx),
        shell_key_binding("secondary-k", OpenSearch, Some("Input"), cx),
        shell_key_binding("secondary-shift-f", OpenSearch, None, cx),
        shell_key_binding("secondary-shift-f", OpenSearch, Some("Input"), cx),
        // Keep the platform's quit shortcut available without a tray icon.
        shell_key_binding("secondary-q", flowy_shell::QuitApp, None, cx),
    ]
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
    flowy_ui::install_scrollbar_motion(
        cx,
        flowy_ui::ResolvedTheme::default().motion_policy(),
    );
    let bindings = global_key_bindings(cx);
    cx.bind_keys(bindings);
    cx.set_reduce_motion(
        flowy_ui::ResolvedTheme::default().motion_policy()
            == flowy_ui::MotionPolicy::Reduced,
    );
    flowy_ui::install_initial_tab_focus(cx).detach();
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "→ shell::install"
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
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "→ open_main_window"
    );
    let window = open_main_window(cx);
    bind_shell_main_window(window);
    cx.activate(true);
    tracing::debug!(
        target: "flowy.boot",
        stage = "app::run",
        "done (window open + activated)"
    );
}

fn open_main_window(cx: &mut App) -> gpui::WindowHandle<FlowyApp> {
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
    let window = cx
        .open_window(options, |window, cx| {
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
        })
        .expect("open main window");
    window
        .update(cx, |app, window, cx| {
            window.on_window_should_close(cx, |window, cx| {
                handle_main_window_close(window, cx);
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
    window
}

/// Shared close behavior for both OS `WM_CLOSE`/close triggers and the custom
/// window caption bar's close button: minimize when a tray icon exists to
/// restore the window, otherwise quit cleanly.
pub(super) fn handle_main_window_close(window: &gpui::Window, cx: &App) {
    if flowy_shell::tray_available() {
        // gpui-pre has no `Window::set_visible`, so minimizing is the closest
        // "keep the process alive" move the tray can still restore from.
        window.minimize_window();
        return;
    }
    cx.quit();
}

static SHELL_MAIN: OnceLock<
    std::sync::Mutex<Option<gpui::WindowHandle<FlowyApp>>>,
> = OnceLock::new();

fn bind_shell_main_window(window: gpui::WindowHandle<FlowyApp>) {
    *SHELL_MAIN
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(window);
}

fn ensure_shell_main_window(cx: &mut App) {
    let existing = *SHELL_MAIN
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(window) = existing {
        let alive = window
            .update(cx, |_app, window, _cx| {
                // gpui-pre has no `set_visible`; the window is never hidden now,
                // so bringing it to the front is enough.
                window.activate_window();
            })
            .is_ok();
        if alive {
            cx.activate(true);
            return;
        }
    }
    let window = open_main_window(cx);
    bind_shell_main_window(window);
    cx.activate(true);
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
                app.ota.checked = true;
                app.start_shell_watch(cx);
                apply_pending_deep_links(app, cx);
            });
        });
        vcx.run_until_parked();

        assert!(
            !wake_file.exists(),
            "startup drain_legacy_wake_once must consume wake.request"
        );
        assert_eq!(
            flowy_shell::take_pending(),
            Vec::<String>::new(),
            "apply_pending_deep_links must drain enqueued legacy URLs"
        );
        vcx.read_entity(&app, |app, _| {
            assert_eq!(
                app.invite.inbound_code.as_deref(),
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
            wake_file.exists(),
            "250ms hot loop must leave legacy wake.request untouched"
        );
        assert_eq!(flowy_shell::take_wake(&root), None);
        assert_eq!(flowy_shell::take_pending(), Vec::<String>::new());
        vcx.read_entity(&app, |app, _| {
            assert_eq!(
                app.invite.inbound_code.as_deref(),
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
    fn turn_notification_payload_prioritizes_attention_error_busy_and_done() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        let (tag, title, _) = turn_finished_notification_payload(
            &i18n,
            true,
            true,
            true,
            Some("天气"),
        )
        .unwrap();
        assert_eq!(tag, "task-attention");
        assert_eq!(title, "任务需要你确认");

        let (tag, title, _) = turn_finished_notification_payload(
            &i18n,
            false,
            true,
            true,
            Some("天气"),
        )
        .unwrap();
        assert_eq!(tag, "task-error");
        assert_eq!(title, "任务遇到中断");

        assert!(
            turn_finished_notification_payload(
                &i18n,
                false,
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
            false,
            Some("Weather"),
        )
        .unwrap();
        assert_eq!(tag, "task-done");
        assert_eq!(title, "Task complete");
        assert!(body.contains("Weather"));
        assert!(body.contains("Flowy"));
    }
}
