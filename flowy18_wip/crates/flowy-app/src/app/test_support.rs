use crate::app::FlowyApp;
use crate::session::SessionStore;
use flowy_ui::{MODAL_VIEWPORT_INSET, ModalSize};
use gpui::{
    AppContext as _, Bounds, Entity, Pixels, Size, TestAppContext,
    VisualTestContext, Window, WindowBounds, WindowOptions, px, size,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn test_root(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "flowy-app-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");
    root
}

pub(super) fn open_sized_app(
    cx: &TestAppContext,
    root: &Path,
    width: f32,
    height: f32,
) -> (Entity<FlowyApp>, VisualTestContext) {
    let mut view_slot = None;
    let mut window_slot = None;
    let root = root.to_path_buf();
    cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                },
                |window, cx| {
                    let entity = cx.new(|cx| {
                        FlowyApp::new(
                            SessionStore::new(root),
                            false,
                            window,
                            cx,
                        )
                    });
                    view_slot = Some(entity.clone());
                    entity
                },
            )
            .expect("test window opened");
        window_slot = Some(handle);
    });
    let view = view_slot.expect("app entity");
    let handle = window_slot.expect("window handle");
    let vcx = VisualTestContext::from_window(handle.into(), cx);
    (view, vcx)
}

pub(super) fn settle_frames(vcx: &mut VisualTestContext) {
    for _ in 0..80 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let callbacks = vcx.update(Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        if callbacks == 0 {
            break;
        }
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));
}

pub(super) fn assert_modal_centered(
    panel: Bounds<Pixels>,
    vp: Size<Pixels>,
    max_width: Pixels,
    context: &str,
) {
    assert!(
        panel.left() >= MODAL_VIEWPORT_INSET - px(0.5)
            && panel.right() <= vp.width - MODAL_VIEWPORT_INSET + px(0.5)
            && panel.top() >= MODAL_VIEWPORT_INSET - px(0.5)
            && panel.bottom() <= vp.height - MODAL_VIEWPORT_INSET + px(0.5),
        "{context}: violates 24px inset: {panel:?} vs {vp:?}"
    );
    assert!(
        (panel.center().x - vp.width / 2.).abs() <= px(1.)
            && (panel.center().y - vp.height / 2.).abs() <= px(1.),
        "{context}: not centered: {panel:?} vs {vp:?}"
    );
    assert!(
        panel.size.width <= max_width + px(0.5),
        "{context}: exceeded max width {max_width:?}, got {:?}",
        panel.size.width
    );
}

pub(super) fn assert_modal_tier(
    panel: Bounds<Pixels>,
    vp: Size<Pixels>,
    tier: ModalSize,
    context: &str,
) {
    let expected = tier.max_width();
    assert_modal_centered(panel, vp, expected, context);
    assert!(
        (panel.size.width - expected).abs() <= px(1.),
        "{context}: expected {tier:?} width {expected:?}, got {:?}",
        panel.size.width
    );
}

pub(super) fn assert_selector_centered(
    vcx: &mut VisualTestContext,
    selector: &'static str,
    max_width: Pixels,
) -> Bounds<Pixels> {
    let vp = vcx.update(|window, _| window.viewport_size());
    let panel = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} bounds must be painted"));
    assert_modal_centered(panel, vp, max_width, selector);
    panel
}

const fn effective_wait_timeout(
    timeout: std::time::Duration,
) -> std::time::Duration {
    #[cfg(windows)]
    {
        const FLOOR: std::time::Duration = std::time::Duration::from_secs(20);
        if timeout.as_nanos() < FLOOR.as_nanos() {
            return FLOOR;
        }
    }
    timeout
}

/// Polls a GPUI test app context while advancing the fake background clock
/// until `predicate` returns `true`, panicking loudly if `timeout` elapses.
pub(in crate::app) fn wait_for_background_worker(
    cx: &TestAppContext,
    timeout: std::time::Duration,
    label: &str,
    mut predicate: impl FnMut() -> bool,
) {
    let effective = effective_wait_timeout(timeout);
    let deadline = std::time::Instant::now() + effective;
    loop {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        if predicate() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{label} timed out after {effective:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
