//! External foreground window tracking and safe focus restoration for tray
//! roundtrips (Issue #864 P0-05 / T7a).
//!
//! Why Z-order fallback + passive observation are both needed on Windows:
//! - Left-clicking the system tray icon focuses the taskbar (`Shell_TrayWnd`,
//!   `Shell_SecondaryTrayWnd`, or overflow flyouts) before `gpui-tray` delivers
//!   `BackendEvent::Activated`.
//! - Right-clicking the tray icon calls `SetForegroundWindow(tray_hwnd)` on
//!   `gpui-tray-hidden-window-class` before showing the popup menu.
//! - Reading `GetForegroundWindow()` only inside `ensure_main_window` therefore
//!   frequently sees a shell/tray surface rather than the user's editor,
//!   browser, or file manager.
//!
//! This module pairs passive observation of eligible external foreground
//! windows with Z-order inspection (filtering self-process windows, tool
//! windows, and primary/secondary shell surfaces) and only returns focus when
//! Flowy itself is still the foreground window being minimized back to tray.

use std::cell::RefCell;
use std::fmt;

/// Opaque native top-level window handle (`HWND` on Windows stored as `isize`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NativeWindowId(pub isize);

/// Snapshot of a native top-level window used to decide whether it is a valid
/// external focus target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowCandidate {
    pub id: NativeWindowId,
    pub process_id: u32,
    pub class_name: String,
    pub visible: bool,
    pub minimized: bool,
    pub is_tool_window: bool,
    pub is_topmost: bool,
}

/// Outcome of attempting to restore foreground focus when minimizing back to
/// the system tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusRestoreOutcome {
    /// No eligible external foreground window was recorded before activation.
    NoRecordedTarget,
    /// Flowy was not the active foreground window when minimizing; skipped so
    /// focus is never stolen from the window the user already switched to.
    SkippedNotForeground,
    /// The recorded window is no longer alive, visible, unminimized, or
    /// external. Cleared safely without stealing focus.
    SkippedTargetUnavailable,
    /// Returned foreground focus to the recorded external window.
    Restored(NativeWindowId),
    /// The OS declined `SetForegroundWindow` (for example foreground lock or
    /// non-interactive session). Cleared safely without error.
    OsRejected(NativeWindowId),
}

/// Platform abstraction for inspecting and restoring OS foreground windows.
///
/// Desktop Windows builds use [`default_backend`] backed by minimal `user32`
/// FFI; headless tests inject deterministic fake implementations via
/// [`ScopedFocusBackend`].
pub trait FocusBackend: fmt::Debug {
    /// Current OS process ID.
    fn current_process_id(&self) -> u32;

    /// Current foreground window snapshot, if any.
    fn foreground_window(&self) -> Option<WindowCandidate>;

    /// Top-level windows in Z-order from topmost to bottommost.
    fn top_level_windows_z_order(&self) -> Vec<WindowCandidate>;

    /// Current metadata for a previously recorded native window handle.
    fn inspect_window(&self, id: NativeWindowId) -> Option<WindowCandidate>;

    /// Attempt to return foreground focus to `id`.
    fn set_foreground_window(&self, id: NativeWindowId) -> bool;
}

/// Windows shell, taskbar (including multi-monitor secondary taskbars), tray
/// overflow, popup menu, and `gpui-tray` hidden message window classes that
/// must never be recorded as user focus return targets.
const IGNORED_SHELL_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Windows.UI.Core.CoreWindow",
    "Shell_InputSwitchTopLevelWindow",
    "Progman",
    "WorkerW",
    "TrayNotifyWnd",
    "ReBarWindow32",
    "MSTaskSwWClass",
    "gpui-tray-hidden-window-class",
    "#32768",
];

/// Returns `true` when `class_name` identifies a desktop shell, taskbar, tray
/// overflow, or hidden tray helper window rather than a user application.
#[must_use]
pub fn is_ignored_shell_class(class_name: &str) -> bool {
    let trimmed = class_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    IGNORED_SHELL_CLASSES
        .iter()
        .any(|ignored| trimmed.eq_ignore_ascii_case(ignored))
}

/// Returns `true` when `candidate` is a live, visible, non-minimized external
/// application window suitable as a focus return target.
#[must_use]
pub fn is_eligible_external_window(
    candidate: &WindowCandidate,
    current_pid: u32,
) -> bool {
    candidate.id.0 != 0
        && candidate.process_id != 0
        && candidate.process_id != current_pid
        && candidate.visible
        && !candidate.minimized
        && !candidate.is_tool_window
        && !is_ignored_shell_class(&candidate.class_name)
}

/// Returns `true` when `candidate` is one of this process's real application
/// windows (not `gpui-tray`'s hidden helper window).
fn is_own_app_window(candidate: &WindowCandidate, current_pid: u32) -> bool {
    candidate.id.0 != 0
        && candidate.process_id == current_pid
        && !is_ignored_shell_class(&candidate.class_name)
}

/// Deterministic state machine tracking the user's prior external foreground
/// window across tray activate -> minimize roundtrips.
#[derive(Debug)]
pub struct FocusTracker {
    backend: Box<dyn FocusBackend>,
    last_observed_external: Option<NativeWindowId>,
    return_target: Option<NativeWindowId>,
}

impl FocusTracker {
    /// Creates a tracker backed by the current platform's default OS adapter.
    #[must_use]
    pub fn new() -> Self {
        Self::with_backend(default_backend())
    }

    /// Creates a tracker with an explicit [`FocusBackend`].
    #[must_use]
    pub fn with_backend(backend: Box<dyn FocusBackend>) -> Self {
        Self {
            backend,
            last_observed_external: None,
            return_target: None,
        }
    }

    /// Returns the currently recorded external return target, if any.
    #[must_use]
    pub const fn recorded_target(&self) -> Option<NativeWindowId> {
        self.return_target
    }

    /// Clears any recorded return target without modifying OS focus.
    pub const fn clear_target(&mut self) {
        self.return_target = None;
    }

    /// Returns `true` when one of this process's own application windows is
    /// currently the OS foreground window and is visible and unminimized.
    #[must_use]
    pub fn is_own_app_foreground_unminimized(&self) -> bool {
        let current_pid = self.backend.current_process_id();
        self.backend.foreground_window().is_some_and(|fg| {
            is_own_app_window(&fg, current_pid) && fg.visible && !fg.minimized
        })
    }

    /// Passively observes the current foreground window while Flowy is in the
    /// background so subsequent tray clicks (which focus the taskbar) still
    /// know the user's true last external window, including across monitors.
    pub fn observe_external_foreground(&mut self) -> Option<NativeWindowId> {
        let current_pid = self.backend.current_process_id();
        let fg = self.backend.foreground_window()?;
        if is_eligible_external_window(&fg, current_pid) {
            self.last_observed_external = Some(fg.id);
            return Some(fg.id);
        }
        None
    }

    /// Captures the user's prior external foreground window immediately before
    /// activating or reopening the main Flowy window.
    ///
    /// Rules:
    /// 1. If the current OS foreground window is itself an eligible external
    ///    window, record it directly.
    /// 2. If Flowy's own application window is already in the foreground,
    ///    preserve any previously captured `return_target` so repeated tray
    ///    `Show` clicks never erase the original return destination.
    /// 3. Otherwise (the foreground window is a taskbar, tray overflow flyout,
    ///    popup menu, `gpui-tray-hidden-window-class`, desktop, or absent),
    ///    resolve the most recent eligible external window from Z-order and the
    ///    last passively observed external window.
    pub fn capture_before_activate(&mut self) -> Option<NativeWindowId> {
        let current_pid = self.backend.current_process_id();
        if let Some(fg) = self.backend.foreground_window() {
            if is_eligible_external_window(&fg, current_pid) {
                self.last_observed_external = Some(fg.id);
                self.return_target = Some(fg.id);
                return self.return_target;
            }
            if is_own_app_window(&fg, current_pid) && !fg.minimized {
                return self.return_target;
            }
        }

        let resolved = self.resolve_external_from_z_order(current_pid);
        if let Some(id) = resolved {
            self.last_observed_external = Some(id);
            self.return_target = Some(id);
        }
        self.return_target
    }

    fn resolve_external_from_z_order(
        &self,
        current_pid: u32,
    ) -> Option<NativeWindowId> {
        let z_order = self.backend.top_level_windows_z_order();
        let top_normal = z_order
            .iter()
            .find(|c| {
                !c.is_topmost && is_eligible_external_window(c, current_pid)
            })
            .map(|c| c.id);
        let top_any = z_order
            .iter()
            .find(|c| is_eligible_external_window(c, current_pid))
            .map(|c| c.id);

        if let Some(observed) = self.last_observed_external
            && let Some(info) = self.backend.inspect_window(observed)
            && is_eligible_external_window(&info, current_pid)
        {
            // If the user was explicitly working in a topmost external window
            // (and it is still topmost at the front of Z-order), prefer it over
            // an unrelated background normal window.
            if info.is_topmost && top_any == Some(observed) {
                return Some(observed);
            }
            // If Z-order yielded no normal external window (for example a
            // restricted session or empty enumeration), fall back to the live
            // passively observed external window.
            if top_normal.is_none() {
                return Some(observed);
            }
        }

        top_normal.or(top_any)
    }

    /// Restores foreground focus to the recorded external window when the user
    /// minimizes Flowy back to the system tray.
    ///
    /// Never steals focus: if `was_app_active` is `false`, or if the OS reports
    /// that an external window already holds foreground focus, this clears the
    /// target and returns [`FocusRestoreOutcome::SkippedNotForeground`] without
    /// calling `SetForegroundWindow`.
    pub fn restore_after_minimize(
        &mut self,
        was_app_active: bool,
    ) -> FocusRestoreOutcome {
        let Some(target) = self.return_target.take() else {
            return FocusRestoreOutcome::NoRecordedTarget;
        };
        if !was_app_active {
            return FocusRestoreOutcome::SkippedNotForeground;
        }
        let current_pid = self.backend.current_process_id();
        if let Some(fg) = self.backend.foreground_window()
            && fg.process_id != current_pid
        {
            return FocusRestoreOutcome::SkippedNotForeground;
        }
        let Some(info) = self.backend.inspect_window(target) else {
            return FocusRestoreOutcome::SkippedTargetUnavailable;
        };
        if !is_eligible_external_window(&info, current_pid) {
            return FocusRestoreOutcome::SkippedTargetUnavailable;
        }
        if self.backend.set_foreground_window(target) {
            FocusRestoreOutcome::Restored(target)
        } else {
            FocusRestoreOutcome::OsRejected(target)
        }
    }
}

impl Default for FocusTracker {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static FOCUS_TRACKER: RefCell<FocusTracker> = RefCell::new(FocusTracker::new());
}

/// RAII guard that swaps the thread-local [`FocusBackend`] and restores the
/// previous tracker on drop. Intended for deterministic headless tests.
#[derive(Debug)]
pub struct ScopedFocusBackend {
    previous: Option<FocusTracker>,
}

impl ScopedFocusBackend {
    /// Installs `backend` on the current thread until this guard is dropped.
    #[must_use]
    pub fn install(backend: Box<dyn FocusBackend>) -> Self {
        let previous = FOCUS_TRACKER.with(|slot| {
            std::mem::replace(
                &mut *slot.borrow_mut(),
                FocusTracker::with_backend(backend),
            )
        });
        Self {
            previous: Some(previous),
        }
    }
}

impl Drop for ScopedFocusBackend {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            FOCUS_TRACKER.with(|slot| {
                *slot.borrow_mut() = previous;
            });
        }
    }
}

/// Observe the current external foreground window while Flowy is inactive.
pub fn observe_external_foreground() -> Option<NativeWindowId> {
    FOCUS_TRACKER.with(|slot| slot.borrow_mut().observe_external_foreground())
}

/// Capture the prior external foreground window before activating Flowy.
pub fn capture_external_foreground_before_activate() -> Option<NativeWindowId> {
    FOCUS_TRACKER.with(|slot| slot.borrow_mut().capture_before_activate())
}

/// Restore focus to the previously recorded external window when minimizing
/// Flowy back to the tray.
pub fn restore_previous_focus_after_minimize(
    was_app_active: bool,
) -> FocusRestoreOutcome {
    FOCUS_TRACKER
        .with(|slot| slot.borrow_mut().restore_after_minimize(was_app_active))
}

/// Clear any recorded return-focus target (used on quit or macOS `cx.hide()`).
pub fn clear_recorded_external_foreground() {
    FOCUS_TRACKER.with(|slot| slot.borrow_mut().clear_target());
}

/// Read the currently recorded return-focus target, if any.
#[must_use]
pub fn recorded_external_foreground() -> Option<NativeWindowId> {
    FOCUS_TRACKER.with(|slot| slot.borrow().recorded_target())
}

/// Returns `true` when this process's own application window is currently the
/// OS foreground window and is visible and unminimized.
#[must_use]
pub fn is_app_window_foreground_unminimized() -> bool {
    FOCUS_TRACKER.with(|slot| slot.borrow().is_own_app_foreground_unminimized())
}

#[cfg(target_os = "windows")]
fn default_backend() -> Box<dyn FocusBackend> {
    Box::new(windows_backend::WindowsFocusBackend)
}

#[cfg(not(target_os = "windows"))]
fn default_backend() -> Box<dyn FocusBackend> {
    Box::new(NoopFocusBackend)
}

#[cfg(not(target_os = "windows"))]
#[derive(Debug)]
struct NoopFocusBackend;

#[cfg(not(target_os = "windows"))]
impl FocusBackend for NoopFocusBackend {
    fn current_process_id(&self) -> u32 {
        std::process::id()
    }

    fn foreground_window(&self) -> Option<WindowCandidate> {
        None
    }

    fn top_level_windows_z_order(&self) -> Vec<WindowCandidate> {
        Vec::new()
    }

    fn inspect_window(&self, _id: NativeWindowId) -> Option<WindowCandidate> {
        None
    }

    fn set_foreground_window(&self, _id: NativeWindowId) -> bool {
        false
    }
}

#[cfg(target_os = "windows")]
mod windows_backend {
    use super::{FocusBackend, NativeWindowId, WindowCandidate};

    const GW_HWNDNEXT: u32 = 2;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const MAX_Z_ORDER_SCAN: usize = 128;

    #[expect(
        unsafe_code,
        reason = "Win32 user32 FFI declarations for foreground window tracking and safe focus restoration"
    )]
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetTopWindow(hwnd: isize) -> isize;
        fn GetWindow(hwnd: isize, cmd: u32) -> isize;
        fn IsWindow(hwnd: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, process_id: *mut u32) -> u32;
        fn GetClassNameW(
            hwnd: isize,
            class_name: *mut u16,
            max_count: i32,
        ) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    #[derive(Debug)]
    pub(super) struct WindowsFocusBackend;

    impl WindowsFocusBackend {
        #[expect(
            unsafe_code,
            reason = "Win32 user32 queries read immutable window metadata for a validated HWND"
        )]
        fn snapshot_hwnd(hwnd: isize) -> Option<WindowCandidate> {
            if hwnd == 0 {
                return None;
            }
            // SAFETY: `IsWindow` validates any integer handle value without
            // dereferencing invalid pointers.
            if unsafe { IsWindow(hwnd) } == 0 {
                return None;
            }
            let mut pid: u32 = 0;
            // SAFETY: `hwnd` is a validated window handle and `&raw mut pid`
            // points to a live aligned stack `u32` for the synchronous call.
            let _ = unsafe { GetWindowThreadProcessId(hwnd, &raw mut pid) };

            const CLASS_NAME_CAP: i32 = 256;
            let mut buf = [0_u16; CLASS_NAME_CAP as usize];
            // SAFETY: `buf` is a live stack array of `CLASS_NAME_CAP` `u16`
            // elements and its exact capacity is passed as `max_count`.
            let len = unsafe {
                GetClassNameW(hwnd, buf.as_mut_ptr(), CLASS_NAME_CAP)
            };
            let class_name = usize::try_from(len)
                .ok()
                .filter(|&n| n > 0 && n <= buf.len())
                .map_or_default(|n| String::from_utf16_lossy(&buf[..n]));

            // SAFETY: `IsWindowVisible`, `IsIconic`, and `GetWindowLongW` only
            // read window state for the validated `hwnd`.
            let visible = unsafe { IsWindowVisible(hwnd) } != 0;
            // SAFETY: `hwnd` was validated by `IsWindow` above.
            let minimized = unsafe { IsIconic(hwnd) } != 0;
            // SAFETY: `GWL_EXSTYLE` is a standard read-only style index for `hwnd`.
            let ex_style =
                unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }.cast_unsigned();

            Some(WindowCandidate {
                id: NativeWindowId(hwnd),
                process_id: pid,
                class_name,
                visible,
                minimized,
                is_tool_window: (ex_style & WS_EX_TOOLWINDOW) != 0,
                is_topmost: (ex_style & WS_EX_TOPMOST) != 0,
            })
        }
    }

    impl FocusBackend for WindowsFocusBackend {
        fn current_process_id(&self) -> u32 {
            std::process::id()
        }

        #[expect(
            unsafe_code,
            reason = "Win32 GetForegroundWindow returns the active desktop HWND"
        )]
        fn foreground_window(&self) -> Option<WindowCandidate> {
            // SAFETY: `GetForegroundWindow` takes no arguments and returns 0
            // when no foreground window exists (e.g. locked desktop / fg=0).
            let hwnd = unsafe { GetForegroundWindow() };
            Self::snapshot_hwnd(hwnd)
        }

        #[expect(
            unsafe_code,
            reason = "Win32 GetTopWindow/GetWindow enumerate top-level Z-order handles"
        )]
        fn top_level_windows_z_order(&self) -> Vec<WindowCandidate> {
            let mut result = Vec::new();
            // SAFETY: `GetTopWindow(0)` returns the topmost desktop top-level HWND.
            let mut current = unsafe { GetTopWindow(0) };
            let mut steps = 0;
            while current != 0 && steps < MAX_Z_ORDER_SCAN {
                steps += 1;
                if let Some(candidate) = Self::snapshot_hwnd(current) {
                    result.push(candidate);
                }
                // SAFETY: `GetWindow(..., GW_HWNDNEXT)` safely walks sibling
                // top-level windows and returns 0 at the end of the list.
                let next = unsafe { GetWindow(current, GW_HWNDNEXT) };
                if next == current {
                    break;
                }
                current = next;
            }
            result
        }

        fn inspect_window(
            &self,
            id: NativeWindowId,
        ) -> Option<WindowCandidate> {
            Self::snapshot_hwnd(id.0)
        }

        #[expect(
            unsafe_code,
            reason = "Win32 SetForegroundWindow hands foreground activation back to a validated external HWND"
        )]
        fn set_foreground_window(&self, id: NativeWindowId) -> bool {
            if id.0 == 0 {
                return false;
            }
            // SAFETY: `IsWindow` re-validates `id.0` immediately prior to
            // handing off foreground focus via `SetForegroundWindow`.
            if unsafe { IsWindow(id.0) } == 0 {
                return false;
            }
            // SAFETY: `id.0` is a live HWND; Windows enforces foreground lock
            // rules and returns 0 if disallowed.
            unsafe { SetForegroundWindow(id.0) != 0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FocusBackend, FocusRestoreOutcome, FocusTracker, NativeWindowId,
        ScopedFocusBackend, WindowCandidate,
        capture_external_foreground_before_activate,
        clear_recorded_external_foreground,
        is_app_window_foreground_unminimized, is_eligible_external_window,
        is_ignored_shell_class, observe_external_foreground,
        recorded_external_foreground, restore_previous_focus_after_minimize,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    const FLOWY_PID: u32 = 1000;
    const FLOWY_MAIN: NativeWindowId = NativeWindowId(100);
    const TRAY_HIDDEN: NativeWindowId = NativeWindowId(101);
    const TASKBAR_PRIMARY: NativeWindowId = NativeWindowId(200);
    const TASKBAR_SECONDARY: NativeWindowId = NativeWindowId(201);
    const TRAY_OVERFLOW: NativeWindowId = NativeWindowId(202);
    const EDITOR_WIN: NativeWindowId = NativeWindowId(301);
    const BROWSER_WIN: NativeWindowId = NativeWindowId(302);
    const EXPLORER_WIN: NativeWindowId = NativeWindowId(303);
    const SECOND_MONITOR_EDITOR: NativeWindowId = NativeWindowId(304);
    const APPROVAL_CALLER_WIN: NativeWindowId = NativeWindowId(305);
    const PIP_TOPMOST_WIN: NativeWindowId = NativeWindowId(306);

    #[derive(Debug, Default)]
    struct FakeDesktopState {
        foreground: Option<NativeWindowId>,
        z_order: Vec<NativeWindowId>,
        windows: HashMap<NativeWindowId, WindowCandidate>,
        restore_calls: Vec<NativeWindowId>,
        os_accept_restore: bool,
    }

    #[derive(Clone, Debug)]
    struct FakeFocusBackend {
        state: Rc<RefCell<FakeDesktopState>>,
    }

    impl FakeFocusBackend {
        fn new() -> (Self, Rc<RefCell<FakeDesktopState>>) {
            let state = Rc::new(RefCell::new(FakeDesktopState {
                os_accept_restore: true,
                ..FakeDesktopState::default()
            }));
            (
                Self {
                    state: Rc::clone(&state),
                },
                state,
            )
        }
    }

    impl FocusBackend for FakeFocusBackend {
        fn current_process_id(&self) -> u32 {
            FLOWY_PID
        }

        fn foreground_window(&self) -> Option<WindowCandidate> {
            let state = self.state.borrow();
            let id = state.foreground?;
            state.windows.get(&id).cloned()
        }

        fn top_level_windows_z_order(&self) -> Vec<WindowCandidate> {
            let state = self.state.borrow();
            state
                .z_order
                .iter()
                .filter_map(|id| state.windows.get(id).cloned())
                .collect()
        }

        fn inspect_window(
            &self,
            id: NativeWindowId,
        ) -> Option<WindowCandidate> {
            self.state.borrow().windows.get(&id).cloned()
        }

        fn set_foreground_window(&self, id: NativeWindowId) -> bool {
            let mut state = self.state.borrow_mut();
            state.restore_calls.push(id);
            if state.os_accept_restore && state.windows.contains_key(&id) {
                state.foreground = Some(id);
                true
            } else {
                false
            }
        }
    }

    fn candidate(
        id: NativeWindowId,
        process_id: u32,
        class_name: &str,
    ) -> WindowCandidate {
        WindowCandidate {
            id,
            process_id,
            class_name: class_name.to_owned(),
            visible: true,
            minimized: false,
            is_tool_window: false,
            is_topmost: false,
        }
    }

    fn seed_desktop(state: &mut FakeDesktopState) {
        for win in [
            candidate(FLOWY_MAIN, FLOWY_PID, "FlowyMainWindow"),
            candidate(TRAY_HIDDEN, FLOWY_PID, "gpui-tray-hidden-window-class"),
            candidate(TASKBAR_PRIMARY, 500, "Shell_TrayWnd"),
            candidate(TASKBAR_SECONDARY, 500, "Shell_SecondaryTrayWnd"),
            candidate(
                TRAY_OVERFLOW,
                500,
                "TopLevelWindowForOverflowXamlIsland",
            ),
            candidate(EDITOR_WIN, 2001, "Chrome_WidgetWin_1"),
            candidate(BROWSER_WIN, 2002, "MozillaWindowClass"),
            candidate(EXPLORER_WIN, 500, "CabinetWClass"),
            candidate(SECOND_MONITOR_EDITOR, 2003, "Notepad"),
            candidate(APPROVAL_CALLER_WIN, 2004, "Chrome_WidgetWin_1"),
            WindowCandidate {
                is_topmost: true,
                ..candidate(PIP_TOPMOST_WIN, 2005, "PiPPlayerWindow")
            },
        ] {
            state.windows.insert(win.id, win);
        }
    }

    #[test]
    fn shell_and_self_window_filters_exclude_taskbars_overflow_and_tool_windows()
     {
        assert!(is_ignored_shell_class("Shell_TrayWnd"));
        assert!(is_ignored_shell_class("shell_secondarytraywnd"));
        assert!(is_ignored_shell_class("NotifyIconOverflowWindow"));
        assert!(is_ignored_shell_class(
            "TopLevelWindowForOverflowXamlIsland"
        ));
        assert!(is_ignored_shell_class("gpui-tray-hidden-window-class"));
        assert!(!is_ignored_shell_class("CabinetWClass"));

        assert!(!is_eligible_external_window(
            &candidate(FLOWY_MAIN, FLOWY_PID, "FlowyMainWindow"),
            FLOWY_PID
        ));
        assert!(!is_eligible_external_window(
            &candidate(TASKBAR_SECONDARY, 500, "Shell_SecondaryTrayWnd"),
            FLOWY_PID
        ));
        assert!(!is_eligible_external_window(
            &WindowCandidate {
                is_tool_window: true,
                ..candidate(EDITOR_WIN, 2001, "Chrome_WidgetWin_1")
            },
            FLOWY_PID
        ));
        assert!(!is_eligible_external_window(
            &WindowCandidate {
                minimized: true,
                ..candidate(EDITOR_WIN, 2001, "Chrome_WidgetWin_1")
            },
            FLOWY_PID
        ));
        assert!(is_eligible_external_window(
            &candidate(EXPLORER_WIN, 500, "CabinetWClass"),
            FLOWY_PID
        ));
    }

    #[test]
    fn t7a_twenty_tray_roundtrips_across_editor_browser_explorer_multimonitor_and_approval()
     {
        let (backend, state) = FakeFocusBackend::new();
        seed_desktop(&mut state.borrow_mut());
        let mut tracker = FocusTracker::with_backend(Box::new(backend));

        // 5 scenarios x 4 cycles = 20 tray roundtrips covering taskbar click,
        // right-click hidden tray hwnd, multi-monitor secondary taskbar,
        // tray overflow flyout, and direct wake.
        let scenarios = [
            ("editor-via-primary-taskbar", EDITOR_WIN, TASKBAR_PRIMARY),
            ("browser-via-tray-menu-hwnd", BROWSER_WIN, TRAY_HIDDEN),
            ("explorer-via-overflow", EXPLORER_WIN, TRAY_OVERFLOW),
            (
                "multimonitor-editor-via-secondary-taskbar",
                SECOND_MONITOR_EDITOR,
                TASKBAR_SECONDARY,
            ),
            (
                "approval-caller-direct",
                APPROVAL_CALLER_WIN,
                APPROVAL_CALLER_WIN,
            ),
        ];

        let mut total_roundtrips = 0;
        for cycle in 0..4 {
            for &(label, caller, click_surface) in &scenarios {
                {
                    let mut s = state.borrow_mut();
                    s.foreground = Some(caller);
                    s.z_order = vec![
                        PIP_TOPMOST_WIN,
                        click_surface,
                        caller,
                        FLOWY_MAIN,
                    ];
                }
                assert_eq!(
                    tracker.observe_external_foreground(),
                    Some(caller),
                    "cycle {cycle} {label}: passive observer tracks caller"
                );

                // User clicks the tray icon (focus shifts to taskbar / overflow
                // / tray hidden hwnd) right before ShowMainWindow fires.
                state.borrow_mut().foreground = Some(click_surface);
                assert_eq!(
                    tracker.capture_before_activate(),
                    Some(caller),
                    "cycle {cycle} {label}: capture must ignore shell surface"
                );

                // Flowy activates and comes to foreground.
                state.borrow_mut().foreground = Some(FLOWY_MAIN);
                assert!(tracker.is_own_app_foreground_unminimized());

                // Repeated ShowMainWindow while already foreground preserves target.
                assert_eq!(tracker.capture_before_activate(), Some(caller));

                // User closes/minimizes back to tray -> focus returns to caller.
                let outcome = tracker.restore_after_minimize(true);
                assert_eq!(
                    outcome,
                    FocusRestoreOutcome::Restored(caller),
                    "cycle {cycle} {label}: focus must return to original window"
                );
                assert_eq!(state.borrow().foreground, Some(caller));
                assert_eq!(tracker.recorded_target(), None);
                total_roundtrips += 1;
            }
        }
        assert_eq!(total_roundtrips, 20);
        assert_eq!(state.borrow().restore_calls.len(), 20);
    }

    #[test]
    fn restore_never_steals_focus_when_user_switched_away_or_target_vanished() {
        let (backend, state) = FakeFocusBackend::new();
        seed_desktop(&mut state.borrow_mut());
        let mut tracker = FocusTracker::with_backend(Box::new(backend));

        // Case 1: user manually Alt-Tab'd to Browser while Flowy was open.
        {
            let mut s = state.borrow_mut();
            s.foreground = Some(EDITOR_WIN);
            s.z_order = vec![EDITOR_WIN, BROWSER_WIN, FLOWY_MAIN];
        }
        assert_eq!(tracker.capture_before_activate(), Some(EDITOR_WIN));
        state.borrow_mut().foreground = Some(BROWSER_WIN);

        assert_eq!(
            tracker.restore_after_minimize(false),
            FocusRestoreOutcome::SkippedNotForeground
        );
        assert!(
            state.borrow().restore_calls.is_empty(),
            "must never call SetForegroundWindow when Flowy is inactive"
        );
        assert_eq!(state.borrow().foreground, Some(BROWSER_WIN));

        // Case 2: even if `was_app_active` flag is stale true, OS foreground
        // belongs to another process -> still must NOT steal focus.
        state.borrow_mut().foreground = Some(EDITOR_WIN);
        assert_eq!(tracker.capture_before_activate(), Some(EDITOR_WIN));
        state.borrow_mut().foreground = Some(BROWSER_WIN);
        assert_eq!(
            tracker.restore_after_minimize(true),
            FocusRestoreOutcome::SkippedNotForeground
        );
        assert_eq!(state.borrow().restore_calls, Vec::new());

        // Case 3: recorded target closed while Flowy was open -> safe skip.
        state.borrow_mut().foreground = Some(EDITOR_WIN);
        assert_eq!(tracker.capture_before_activate(), Some(EDITOR_WIN));
        state.borrow_mut().windows.remove(&EDITOR_WIN);
        state.borrow_mut().foreground = Some(FLOWY_MAIN);
        assert_eq!(
            tracker.restore_after_minimize(true),
            FocusRestoreOutcome::SkippedTargetUnavailable
        );
        assert_eq!(state.borrow().restore_calls, Vec::new());

        // Case 4: recorded target is consumed once; second call is NoRecordedTarget.
        assert_eq!(
            tracker.restore_after_minimize(true),
            FocusRestoreOutcome::NoRecordedTarget
        );
    }

    #[test]
    fn topmost_external_window_is_restored_only_when_it_was_actually_focused() {
        let (backend, state) = FakeFocusBackend::new();
        seed_desktop(&mut state.borrow_mut());
        let mut tracker = FocusTracker::with_backend(Box::new(backend));

        // User was actively working in the topmost PiP window, then clicked tray.
        {
            let mut s = state.borrow_mut();
            s.foreground = Some(PIP_TOPMOST_WIN);
            s.z_order = vec![PIP_TOPMOST_WIN, EDITOR_WIN, FLOWY_MAIN];
        }
        assert_eq!(
            tracker.observe_external_foreground(),
            Some(PIP_TOPMOST_WIN)
        );
        state.borrow_mut().foreground = Some(TASKBAR_PRIMARY);
        assert_eq!(tracker.capture_before_activate(), Some(PIP_TOPMOST_WIN));

        // Conversely, if user worked in Editor (not PiP), Z-order skips PiP
        // and picks Editor even without waiting for a passive observation tick.
        {
            let mut s = state.borrow_mut();
            s.foreground = Some(TASKBAR_PRIMARY);
            s.z_order = vec![PIP_TOPMOST_WIN, EDITOR_WIN, FLOWY_MAIN];
        }
        let mut fresh =
            FocusTracker::with_backend(Box::new(FakeFocusBackend {
                state: Rc::clone(&state),
            }));
        assert_eq!(fresh.capture_before_activate(), Some(EDITOR_WIN));
    }

    #[test]
    fn scoped_focus_backend_routes_thread_local_apis_and_restores_on_drop() {
        let (backend, state) = FakeFocusBackend::new();
        seed_desktop(&mut state.borrow_mut());
        state.borrow_mut().foreground = Some(BROWSER_WIN);
        state.borrow_mut().z_order = vec![BROWSER_WIN, FLOWY_MAIN];

        {
            let _guard = ScopedFocusBackend::install(Box::new(backend));
            assert_eq!(observe_external_foreground(), Some(BROWSER_WIN));
            assert_eq!(
                capture_external_foreground_before_activate(),
                Some(BROWSER_WIN)
            );
            assert_eq!(recorded_external_foreground(), Some(BROWSER_WIN));

            state.borrow_mut().foreground = Some(FLOWY_MAIN);
            assert!(is_app_window_foreground_unminimized());
            assert_eq!(
                restore_previous_focus_after_minimize(true),
                FocusRestoreOutcome::Restored(BROWSER_WIN)
            );
            clear_recorded_external_foreground();
            assert_eq!(recorded_external_foreground(), None);
        }
        assert_eq!(recorded_external_foreground(), None);
    }
}
