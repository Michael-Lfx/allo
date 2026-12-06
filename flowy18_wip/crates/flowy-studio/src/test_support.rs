//! Shared test-only temp-path and `StudioConfig` helpers for `flowy-studio`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flowy_agent::{LlmConfig, Model, Plan};
use flowy_i18n::I18n;
use gpui::AppContext as _;

use crate::panel::StudioConfig;

/// Returns a collision-free temporary directory path under `std::env::temp_dir()`.
///
/// Any leading `flowy-studio-` / `flowy_studio_` / `flowy-` / `flowy_` prefix on
/// `tag` is stripped so callers never produce doubled `flowy-studio-flowy-studio-*`
/// directory names. The directory itself is not created so tests can choose
/// whether to rely on lazy creation or pre-populate fixtures via `create_dir_all`.
pub fn temp_test_path(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let normalized = tag
        .strip_prefix("flowy-studio-")
        .or_else(|| tag.strip_prefix("flowy_studio_"))
        .or_else(|| tag.strip_prefix("flowy-"))
        .or_else(|| tag.strip_prefix("flowy_"))
        .unwrap_or(tag);
    std::env::temp_dir().join(format!(
        "flowy-studio-{normalized}-{}-{stamp}-{seq}",
        std::process::id(),
    ))
}

/// Creates and returns a clean, collision-free temporary directory under
/// `std::env::temp_dir()`.
pub fn temp_test_dir(tag: &str) -> PathBuf {
    let root = temp_test_path(tag);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp test dir");
    root
}

/// Advances the GPUI test clock and draws frames until animations and deferred
/// work settle (bounded to 24 frames to guard against infinite repaint loops).
pub fn draw_settled(cx: &mut gpui::VisualTestContext) {
    for step in 0..24 {
        cx.executor().advance_clock(Duration::from_millis(48));
        cx.run_until_parked();
        let pending = cx.update(|window, cx| {
            let pending = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            pending
        });
        if step >= 4 && pending == 0 {
            break;
        }
    }
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Opens a centered GPUI test window with explicit logical dimensions and
/// returns its root entity plus [`gpui::VisualTestContext`].
pub fn open_sized_window<V: gpui::Render + 'static>(
    cx: &gpui::TestAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<'_, V>) -> V + 'static,
) -> (gpui::Entity<V>, gpui::VisualTestContext) {
    let mut view_slot = None;
    let mut handle_slot = None;
    cx.update(|cx| {
        let bounds = gpui::Bounds::centered(
            None,
            gpui::size(gpui::px(width), gpui::px(height)),
            cx,
        );
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                |window, cx| {
                    let entity = cx.new(|cx| build(window, cx));
                    view_slot = Some(entity.clone());
                    entity
                },
            )
            .expect("open sized test window");
        handle_slot = Some(handle);
    });
    let view = view_slot.expect("window view created");
    let handle = handle_slot.expect("window handle created");
    let vcx = gpui::VisualTestContext::from_window(handle.into(), cx);
    (view, vcx)
}

/// Default offline `StudioConfig` (`Flowy` / `Lite` / `Free` / default drawer width).
pub fn test_studio_config(store_root: PathBuf) -> StudioConfig {
    StudioConfig {
        product: "Flowy",
        i18n: I18n::embedded("Flowy"),
        model: Model::Lite,
        plan: Plan::Free,
        model_info_version: String::new(),
        model_info_open: false,
        store_root,
        drawer_width: crate::drawer::DRAWER_DEFAULT_W,
        llm: LlmConfig::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::temp_test_path;

    #[test]
    fn temp_test_path_normalizes_duplicate_prefixes_and_is_unique() {
        let paths = [
            temp_test_path("flowy-studio-sample"),
            temp_test_path("flowy_studio_sample"),
            temp_test_path("flowy-sample"),
            temp_test_path("flowy_sample"),
            temp_test_path("sample"),
        ];
        for path in &paths {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap();
            assert!(name.starts_with("flowy-studio-sample-"), "got {name}");
            assert!(
                !name.starts_with("flowy-studio-flowy"),
                "doubled prefix leaked: {name}"
            );
        }
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len());
    }
}
